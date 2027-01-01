//! The envelope filter node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_dynamics::{
    EnvelopeFilter as Runner, EnvelopeFilterControls as RunnerControls, EnvelopeFilterSignals,
    FilterResponse,
};
use tutti_dsp_section::Svf;
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, Hz, Q, Samples, Seconds, Semitones, Tail};

/// The frames between two reads of the cells, and between two designs of the filter: the cells are
/// aimed at every frame that is a multiple of it, and the dsp filter designs its cutoff at the same
/// interval.
const GRID: usize = 16;

/// The knobs of an [`EnvelopeFilter`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct EnvelopeFilterControls {
    /// The cutoff (where the filter starts to cut) for a silent input. A control input moves it in
    /// octaves.
    ///
    /// It is kept in the range the filter allows at the graph's sample rate (`Svf::cutoff_range`).
    pub base: Param<Hz>,
    /// How far the cutoff rises for a full-scale input, in semitones. A negative depth sweeps down.
    ///
    /// It is kept within 120 semitones either way. A control input adds semitones.
    pub depth: Param<Semitones>,
    /// How sharp the filter's peak is, its Q. A control input adds to it.
    ///
    /// It is kept from `Svf::MIN_Q` to `Svf::MAX_Q`.
    pub quality: Param<Q>,
    /// How fast the measured level rises, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast the measured level falls, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
}

/// A filter that opens as the sound gets louder, the "auto-wah" of guitar pedals.
///
/// A louder note pushes the *cutoff*, the frequency where the filter starts to cut, higher. The
/// level comes from the loudest channel, and a level over full scale counts as full scale.
///
/// It starts at a base of 1 kHz, a depth of an octave (12 semitones), a quality of
/// [`Q::BUTTERWORTH`], an attack of 10 ms and a release of 100 ms.
///
/// # Examples
///
/// A 4 kHz tone through a low-pass at 500 Hz: a quiet one is cut off, and a loud one opens the
/// filter and passes:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{EnvelopeFilter, FilterResponse};
/// use tutti_units::{Hz, Semitones};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // How much of the tone's height comes out.
/// let passed = |height: f32| -> Result<f32, Box<dyn std::error::Error>> {
///     let (mut wah, knobs) = EnvelopeFilter::<f32>::new(ChannelMap::MONO, FilterResponse::LowPass);
///     knobs.base.store(Hz::new(500.0));
///     knobs.depth.store(Semitones::new(48.0)); // four octaves
///     let mut rig = NodeRig::prepare(&mut wah, RenderConfig::default())?;
///     let [signal, ..] = rig.declaration().audio_inputs().indices::<6>()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     let mut peak = 0.0f32;
///     for block in 0..10 {
///         for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///             *x = height * (std::f32::consts::TAU * ((block * 512 + i) % 12) as f32 / 12.0).sin();
///         }
/// #         let start =
/// #             OutputFrame::new(Frame::new((block * 512) as u64), Alignment::ZERO, Arrival::ZERO);
///         rig.run(Samples::new(512), start)?;
///         peak = rig.audio_output(out).plane(0).iter().fold(0.0, |p, x| p.max(x.abs()));
///     }
///     Ok(peak / height)
/// };
///
/// assert!(passed(0.01)? < 0.05);
/// assert!(passed(1.0)? > 0.8);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | then | a mono control input each: base, depth, quality, attack, release |
/// | audio output 0 | the result, with the signal's channels |
///
/// There is no side-chain.
///
/// # Changing settings while it plays
///
/// The attack and release inputs act at every sample, and those of the base, depth and quality
/// every
/// 8. The cutoff is worked out every 16 samples and glides between.
///
/// The 8-sample points are counted from when the node was built, or from the graph's first sample
/// for a node that rested or was added while playing.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests after silence, once the filter has rung out and the measured
/// level has fallen, which can take about 40 release times.
///
/// Resting keeps the 16-sample count, so what follows a silence does not depend on the block
/// length.
///
/// # How the cutoff is found
///
/// The cutoff is `base * 2^(depth * level / 12)`, with the depth in semitones and the level from 0
/// to
/// 1. The filter is a second-order state-variable filter, of the [`FilterResponse`] you chose.
#[derive(Debug)]
pub struct EnvelopeFilter<F> {
    map: ChannelMap,
    response: FilterResponse,
    cells: EnvelopeFilterControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> EnvelopeFilter<F> {
    /// Creates a filter of the given `response` for a signal with the channels of `map`, and its
    /// knobs.
    ///
    /// See [`EnvelopeFilter`] for an example.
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
            OctaveLaw,
            Svf::<F>::cutoff_range(rate),
        );
        let depth = Control::declare(
            &mut ports,
            cells.depth.clone(),
            LinearLaw,
            -RunnerControls::MAX_DEPTH..=RunnerControls::MAX_DEPTH,
        );
        let quality = Control::declare(
            &mut ports,
            cells.quality.clone(),
            LinearLaw,
            Svf::<F>::MIN_Q..=Svf::<F>::MAX_Q,
        );
        let attack = Control::declare(&mut ports, cells.attack.clone(), OctaveLaw, seconds.clone());
        let release = Control::declare(&mut ports, cells.release.clone(), OctaveLaw, seconds);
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
        let latency = filter.latency();
        ports.set_latency(latency);
        let processor = EnvelopeFilterProcessor {
            filter,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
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
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.filter,
            |_| false,
            // A reset would end a glide.
            |filter| {
                if !StatefulProcessor::is_ramping(filter) {
                    filter.reset();
                }
            },
        ) {
            io.report_idle();
        }
        if !quiet {
            // The level follows the signal and the cutoff follows the level: the first figure of
            // the next silence counts from the end of the call that states it.
            self.idle.set_tail(Tail::Unknown);
        }
    }
}
