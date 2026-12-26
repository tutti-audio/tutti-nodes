//! The dynamic equalizer node.

use crate::Key;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    DynamicEq as Runner, DynamicEqControls as RunnerControls, DynamicEqSignals, DynamicMode,
    MAX_THRESHOLD,
};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::Svf;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Hz, Q, Samples, Seconds, Tail};

/// The frames between two reads of the cells and the ratio's control input, and between two designs
/// of the bell: they are aimed at every frame that is a multiple of it, and the dsp equalizer designs
/// the bell at the same interval.
const GRID: usize = 16;

/// The cells an app writes to move a [`DynamicEq`]; clones share the cells.
///
/// Each cell is kept inside its range: the centre in the dsp design's `Svf::cutoff_range` at the sample rate, the quality from its
/// `Svf::MIN_Q` up to `Svf::MAX_Q`, the threshold from the level of silence (`Db::FLOOR`, -144 dB)
/// up to the dsp's `MAX_THRESHOLD`, the ratio from 1 up, the times from zero up and the range from 0
/// to the dsp's `DynamicEqControls::MAX_RANGE` (100 dB). The ratio is kept there with its control
/// input; what the other control inputs add is kept by the dsp runner in its own domain.
#[derive(Clone, Debug, Controls)]
pub struct DynamicEqControls {
    /// The centre of the band. A control input moves it in octaves.
    pub centre: Param<Hz>,
    /// The quality of the bell and of the band-pass the detector measures the key through. A
    /// control input adds to it.
    pub quality: Param<Q>,
    /// The band's level over (downward) or under (upward) which it moves, in dB. A control input
    /// adds dB.
    pub threshold: Param<Db>,
    /// The ratio of the curve, 1 (none) and up. A control input moves it in octaves.
    pub ratio: Param<CompressionRatio>,
    /// The time constant of the band moving toward more movement. A control input moves it in
    /// octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the band moving toward less. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// The most the band moves, in dB. A control input adds dB.
    pub range: Param<Db>,
}

/// One band of dynamic equalization over tutti-dsp-dynamics, of a width, a key and a direction
/// chosen when it is built: a peaking filter (a bell) at a centre whose gain moves with the level of
/// the key in the band.
///
/// The detector reads the key through a band-pass at the bell's centre and quality and finds its
/// level in dB. The curve of a compressor with a hard knee turns the level into a movement, by
/// `1 - 1/ratio` dB for each dB over the threshold ([`DynamicMode::Downward`]) or under it
/// ([`DynamicMode::Upward`]), and by no more than the range; the band's gain is minus the movement
/// (downward) or plus it (upward) at the centre.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1, only with [`Key::SideChain`]: the key, of the signal's map;
/// 3. a control input each, mono, for the centre, the quality, the threshold, the ratio, the attack,
///    the release and the range, in that order, each an offset in the unit [`DynamicEqControls`]
///    names;
/// 4. audio output 0: the equalized signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The cells, and the ratio's control input, are read at every frame that is a multiple of 16
/// counted from frame 0 of the graph's outputs, and on the first frame of a node added past frame
/// 0; a value that moved aims the equalizer, whose bell ramps to the new design. The other control
/// inputs go to the dsp runner frame by frame (`DynamicEqSignals`) and are never ramped: the centre
/// and the quality are read at every 8th frame counted from the frame the node was built at (frame
/// 0 of the graph's outputs, for a node that was skipped or added late), so an input acts from the
/// next of those, and the threshold, the attack, the release and the range are read at every frame.
/// The bell is still designed every 16 frames. A frame that is not finite moves nothing, and the
/// output does not depend on where the blocks were cut. The knee is hard.
///
/// # Latency, tail and idle
///
/// There is no latency. A band that rests at 0 dB on silence reports idle once the signal, the key
/// and every control input have been silent for the dsp equalizer's tail to 120 dB down
/// (`DynamicEq::tail`: the bell's ring-out and the band's movement coming to rest), and clears the
/// equalizer's state in that call, which puts the bell at 0 dB. The dsp equalizer states no tail
/// while the bell can still move on silence (while the detector and the movement fall, and while
/// the coefficients ramp), and the silence is counted from the end of the first call after a sound,
/// or after a stretch with no figure, that states one. An upward band whose curve lifts silence (a
/// threshold over -144 dB, a ratio over 1 and a range over 0 dB) rests away from 0 dB, and reports
/// idle once the dsp equalizer says it is at rest (`DynamicEq::is_at_rest`), keeping its state. A
/// control input that moves a control leaves the dsp equalizer with no tail until a call whose
/// inputs are all silent. A write to a cell wakes a skipped node (`Processor::wakes`), which moves
/// the equalizer's design interval on by the frames skipped before it reads the cell, so from that
/// call on it plays as a node called all along does. The first call of all moves the interval on by
/// the frames of the graph's outputs before it, so the designs fall on the same frames wherever the
/// node was added.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{DynamicEq, DynamicMode, Key};
/// use tutti_units::Hz;
///
/// let (mut eq, controls) =
///     DynamicEq::<f32>::new(ChannelMap::MONO, Key::SideChain, DynamicMode::Downward);
/// controls.centre.store(Hz::new(6_000.0));
/// let (declaration, _processor) = prepare_alone(&mut eq, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 9);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct DynamicEq<F> {
    map: ChannelMap,
    key: Key,
    mode: DynamicMode,
    cells: DynamicEqControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DynamicEq<F> {
    /// A band over `map` keyed by `key` that moves `mode`, at 1 kHz, a Butterworth quality, -20 dB,
    /// 2:1, 10 ms, 100 ms and a range of 12 dB, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key, mode: DynamicMode) -> (Self, DynamicEqControls) {
        let controls = DynamicEqControls {
            centre: Param::new(Hz::new(1_000.0)),
            quality: Param::new(Q::BUTTERWORTH),
            threshold: Param::new(Db::new(-20.0)),
            ratio: Param::new(CompressionRatio::clamped(2.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            range: Param::new(Db::new(12.0)),
        };
        let node = Self {
            map,
            key,
            mode,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the centre, quality, threshold, ratio, attack, release and range, in that
/// order, in a band moving `mode`.
fn aim(values: [f64; 7], mode: DynamicMode) -> RunnerControls {
    let [centre, quality, threshold, ratio, attack, release, range] = values;
    RunnerControls {
        centre: Hz::new(centre),
        q: Q::clamped(quality),
        mode,
        threshold: Db::new(threshold),
        knee: Db::UNITY,
        ratio: Some(CompressionRatio::clamped(ratio)),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
        range: Db::new(range),
    }
}

impl<F: Float> Node<F> for DynamicEq<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let cells = &self.cells;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let centre = Control::declare(
            &mut ports,
            cells.centre.clone(),
            Offset::Octaves,
            Svf::<F>::cutoff_range(rate),
        );
        let quality = Control::declare(
            &mut ports,
            cells.quality.clone(),
            Offset::Linear,
            Svf::<F>::MIN_Q..=Svf::<F>::MAX_Q,
        );
        let threshold = Control::declare(
            &mut ports,
            cells.threshold.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = Control::declare(
            &mut ports,
            cells.ratio.clone(),
            Offset::Octaves,
            CompressionRatio::MIN..=CompressionRatio::MAX,
        );
        let attack = Control::declare(
            &mut ports,
            cells.attack.clone(),
            Offset::Octaves,
            seconds.clone(),
        );
        let release = Control::declare(&mut ports, cells.release.clone(), Offset::Octaves, seconds);
        let range = Control::declare(
            &mut ports,
            cells.range.clone(),
            Offset::Linear,
            Db::UNITY..=RunnerControls::MAX_RANGE,
        );
        let out = ports.audio_output(self.map);
        let designed = [
            centre.value(),
            quality.value(),
            threshold.value(),
            ratio.value(),
            attack.value(),
            release.value(),
            range.value(),
        ];
        let mut eq = Runner::new(self.map.channels(), rate, Samples::new(GRID))
            .map_err(PrepareError::failed)?;
        eq.retarget_clamped(&aim(designed, self.mode));
        eq.jump_to_target();
        ports.set_latency(eq.latency());
        let processor = DynamicEqProcessor {
            eq,
            mode: self.mode,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            key,
            centre,
            quality,
            threshold,
            ratio,
            attack,
            release,
            range,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct DynamicEqProcessor<F: Float> {
    eq: Runner<F>,
    mode: DynamicMode,
    designed: DesignedValues<7>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    centre: Control<Hz>,
    quality: Control<Q>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    range: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for DynamicEqProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.eq.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.centre.is_silent(&inputs)
                && self.quality.is_silent(&inputs)
                && self.threshold.is_silent(&inputs)
                && self.ratio.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.range.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let values = [
                        self.centre.value(),
                        self.quality.value(),
                        self.threshold.value(),
                        self.ratio.value_at(&inputs, start),
                        self.attack.value(),
                        self.release.value(),
                        self.range.value(),
                    ];
                    if self.designed.update(values) {
                        self.eq.retarget_clamped(&aim(values, self.mode));
                        // The band ramps to the new values, and can rest elsewhere.
                        self.idle.end_report();
                    }
                    if at_once {
                        self.eq.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = DynamicEqSignals {
                    centre: self.centre.modulation(&inputs, range.clone()),
                    q: self.quality.modulation(&inputs, range.clone()),
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                    range: self.range.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.eq.process(signals, key, block)
                });
            }
        }
        if quiet {
            // A band at 0 dB on silence is cleared to it when the tail has run; one that rests
            // elsewhere is at rest when the runner says so.
            let tail = if self.eq.rest().get() == 0.0 {
                self.eq.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.eq,
            Runner::is_at_rest,
            Runner::reset,
        ) {
            io.report_idle();
        }
        if !quiet {
            // The band follows the key: the first figure of the next silence counts from the end of
            // the call that states it.
            self.idle.set_tail(Tail::Unknown);
        }
    }
}
