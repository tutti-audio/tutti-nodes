//! The envelope filter node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    EnvelopeFilter as Runner, EnvelopeFilterControls as RunnerControls, EnvelopeFilterSignals,
    FilterResponse,
};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::Svf;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, Hz, Q, Samples, Seconds, Semitones, Tail};

/// The frames between two reads of the cells, and between two designs of the filter: the cells are
/// aimed at every frame that is a multiple of it, and the dsp filter designs its cutoff at the same
/// interval.
const GRID: usize = 16;

/// The cells an app writes to move an [`EnvelopeFilter`]; clones share the cells.
///
/// Each cell is kept inside its range: the base in the dsp design's `Svf::cutoff_range` at the sample
/// rate, the depth within the dsp's `EnvelopeFilterControls::MAX_DEPTH` (120 semitones) either way,
/// the quality from its `Svf::MIN_Q` up to `Svf::MAX_Q` and the times from zero up. What a control
/// input adds is kept by the dsp runner in the same ranges (the times at zero or more).
#[derive(Clone, Debug, Controls)]
pub struct EnvelopeFilterControls {
    /// The cutoff for a silent input. A control input moves it in octaves.
    pub base: Param<Hz>,
    /// How far the cutoff rises for an input at full scale, in semitones; negative sweeps down. A
    /// control input adds semitones.
    pub depth: Param<Semitones>,
    /// The quality of the filter. A control input adds to it.
    pub quality: Param<Q>,
    /// The time constant of the level rising. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the level falling. A control input moves it in octaves.
    pub release: Param<Seconds>,
}

/// A filter whose cutoff follows the level of its input over tutti-dsp-dynamics, of a width and a
/// response chosen when it is built, as an auto-wah does.
///
/// The level is the envelope of the loudest channel, limited to 1 (full scale); the cutoff is
/// `base * 2^(depth * level / 12)` for the depth in semitones, and the filter is a second-order
/// state-variable section ([`FilterResponse`]) whose cutoff is designed at every 16 frames and
/// ramped between the designs.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. a control input each, mono, for the base, the depth, the quality, the attack and the release,
///    in that order, each an offset in the unit [`EnvelopeFilterControls`] names;
/// 3. audio output 0: the filtered signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing. There is no side chain: the
/// level is the filter's own input.
///
/// # Controls
///
/// The cells are read at every frame that is a multiple of 16 counted from frame 0 of the graph's
/// outputs, and on the first frame of a node added past frame 0; a cell that moved aims the filter
/// through the dsp's `retarget_clamped`, and the cutoff ramps to it. The control inputs go to the
/// dsp runner frame by frame (`EnvelopeFilterSignals`) and are never ramped: the base, the depth
/// and the quality are read at every 8th frame counted from the frame the node was built at (frame
/// 0 of the graph's outputs, for a node that was skipped or added late), so an input acts from the
/// next of those, and the attack and release are read at every frame. A frame that is not finite
/// moves nothing, and the output does not depend on where the blocks were cut.
///
/// # Latency, tail and idle
///
/// There is no latency. With the signal and every control input silent for the dsp filter's tail to
/// 120 dB down (`EnvelopeFilter::tail`: the longest ring-out of the filter over the cutoffs the
/// controls reach, or the level falling to rest) the node reports idle and clears the filter's
/// state in that call, which puts the cutoff at the base. The silent calls after it report again
/// and clear nothing, and a skipped filter is moved on by the frames skipped
/// (`EnvelopeFilter::advance`), so it is where the filter called through the silence is. The clear
/// starts the filter's 16-frame design interval at the end of the call that reports, so the designs
/// of the sound that comes back fall on the graph's multiples of 16 only when that call ends on
/// one. The dsp filter states no tail while the cutoff can still move on silence (while the level
/// falls toward the one that designs the cutoff of silence, and while the coefficients ramp), and
/// the silence is counted from the end of the first call after a sound, or after a stretch with no
/// figure, that states one, up to about 40 release time constants after the sound. A write to a
/// cell wakes a skipped node (`Processor::wakes`), which moves the filter on by the frames skipped
/// before it reads the cell, so from that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{EnvelopeFilter, FilterResponse};
/// use tutti_units::Semitones;
///
/// let (mut wah, controls) = EnvelopeFilter::<f32>::new(ChannelMap::STEREO, FilterResponse::BandPass);
/// controls.depth.store(Semitones::new(24.0));
/// let (declaration, _processor) = prepare_alone(&mut wah, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct EnvelopeFilter<F> {
    map: ChannelMap,
    response: FilterResponse,
    cells: EnvelopeFilterControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> EnvelopeFilter<F> {
    /// A filter over `map` of `response`, at a base of 1 kHz, a depth of an octave (12 semitones), a
    /// Butterworth quality, an attack of 10 ms and a release of 100 ms, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, response: FilterResponse) -> (Self, EnvelopeFilterControls) {
        let defaults = RunnerControls::default();
        let controls = EnvelopeFilterControls {
            base: Param::new(defaults.base),
            depth: Param::new(defaults.depth),
            quality: Param::new(defaults.q),
            attack: Param::new(defaults.times.attack()),
            release: Param::new(defaults.times.release()),
        };
        let node = Self {
            map,
            response,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the base, depth, quality, attack and release, in that order.
fn aim(values: [f64; 5]) -> RunnerControls {
    let [base, depth, quality, attack, release] = values;
    RunnerControls {
        base: Hz::new(base),
        depth: Semitones::new(depth),
        q: Q::clamped(quality),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
    }
}

impl<F: Float> Node<F> for EnvelopeFilter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let cells = &self.cells;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let base = Control::declare(
            &mut ports,
            cells.base.clone(),
            Offset::Octaves,
            Svf::<F>::cutoff_range(rate),
        );
        let depth = Control::declare(
            &mut ports,
            cells.depth.clone(),
            Offset::Linear,
            -RunnerControls::MAX_DEPTH..=RunnerControls::MAX_DEPTH,
        );
        let quality = Control::declare(
            &mut ports,
            cells.quality.clone(),
            Offset::Linear,
            Svf::<F>::MIN_Q..=Svf::<F>::MAX_Q,
        );
        let attack = Control::declare(
            &mut ports,
            cells.attack.clone(),
            Offset::Octaves,
            seconds.clone(),
        );
        let release = Control::declare(&mut ports, cells.release.clone(), Offset::Octaves, seconds);
        let out = ports.audio_output(self.map);
        let designed = [
            base.value(),
            depth.value(),
            quality.value(),
            attack.value(),
            release.value(),
        ];
        let mut filter = Runner::new(self.map.channels(), rate, self.response, Samples::new(GRID))
            .map_err(PrepareError::failed)?;
        filter.retarget_clamped(&aim(designed));
        filter.jump_to_target();
        ports.set_latency(filter.latency());
        let processor = EnvelopeFilterProcessor {
            filter,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            base,
            depth,
            quality,
            attack,
            release,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct EnvelopeFilterProcessor<F: Float> {
    filter: Runner<F>,
    designed: DesignedValues<5>,
    idle: Idle,
    signal: AudioInput,
    base: Control<Hz>,
    depth: Control<Semitones>,
    quality: Control<Q>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for EnvelopeFilterProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.filter.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.base.is_silent(&inputs)
                && self.depth.is_silent(&inputs)
                && self.quality.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let values = [
                        self.base.value(),
                        self.depth.value(),
                        self.quality.value(),
                        self.attack.value(),
                        self.release.value(),
                    ];
                    if self.designed.update(values) {
                        self.filter.retarget_clamped(&aim(values));
                    }
                    if at_once {
                        self.filter.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = EnvelopeFilterSignals {
                    base: self.base.modulation(&inputs, range.clone()),
                    depth: self.depth.modulation(&inputs, range.clone()),
                    q: self.quality.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.filter.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.filter.tail(Idle::FLOOR));
        }
        // Cleared once: `advance` moves a filter on that has not run since it was cleared.
        if self
            .idle
            .rest_runner(quiet, frames, &mut self.filter, |_| false, Runner::reset)
        {
            io.report_idle();
        }
        if !quiet {
            // The level follows the signal and the cutoff follows the level: the first figure of
            // the next silence counts from the end of the call that states it.
            self.idle.set_tail(Tail::Unknown);
        }
    }
}
