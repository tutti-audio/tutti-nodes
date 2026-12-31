//! The leveller node.

use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    ChannelWeights, Leveller as Runner, LevellerControls as RunnerControls, LevellerSignals,
    MAX_THRESHOLD, channel_weights,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, Db, Seconds, Tail};

/// The frames between two reads of the cells, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The knobs of a [`Leveller`].
///
/// Loudness is in LKFS (also written LUFS), a unit of loudness broadcasters use. Clones are the
/// same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct LevellerControls {
    /// The loudness to bring the sound to, in LKFS. A control input adds dB.
    ///
    /// It is kept within 400 either way.
    pub target: Param<Db>,
    /// The most the volume is turned up, from 0 to 60 dB. A control input adds dB.
    pub max_boost: Param<Db>,
    /// The most the volume is turned down, from 0 to 60 dB. A control input adds dB.
    pub max_cut: Param<Db>,
    /// The loudness under which the volume is not turned up, in LKFS.
    ///
    /// It keeps a pause from being made loud. It is kept within 400 either way. A control input
    /// adds dB.
    pub gate: Param<Db>,
    /// How fast the volume turns down when the programme gets louder, as a time constant.
    ///
    /// A control input moves it in octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast the volume turns up when the programme gets quieter, as a time constant.
    ///
    /// A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
}

/// The weights and the channels of a [`Leveller`] disagree in count.
#[derive(Debug)]
struct WeightCount {
    weights: usize,
    channels: usize,
}

impl fmt::Display for WeightCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} channel weights for a signal of {} channels",
            self.weights, self.channels
        )
    }
}

impl core::error::Error for WeightCount {}

/// An automatic volume control: brings a sound to a target loudness.
///
/// Use it to make quiet and loud speakers sound alike. It works slowly, like a hand on a fader,
/// where a compressor follows each syllable.
///
/// Every 100 ms it measures the loudness of the last 3 s of its input, as the broadcast standard
/// ITU-R BS.1770 does. Then it moves one gain toward the target, within the largest boost and cut.
/// The 100 ms steps are counted from the first sample the graph plays. Before the first measurement
/// the volume is not turned up.
///
/// It starts at a target of -23 LKFS, up to 12 dB of boost and of cut, a gate at -50 LKFS, an
/// attack of 0.5 s and a release of 2 s.
///
/// # Examples
///
/// A quiet tone, around -43 LKFS, is 20 dB under the target. It is turned up by the most allowed,
/// 12 dB:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::Leveller;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut leveller, knobs) = Leveller::<f32>::new(ChannelMap::MONO);
/// knobs.release.store(Seconds::new(0.1)); // turn up quickly, for a short example
///
/// let mut rig = NodeRig::prepare(&mut leveller, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<7>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut peak = 0.0f32;
/// for block in 0..400 {
///     // A 1 kHz tone at -40 dB: 48 samples a cycle.
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///         *x = 0.01 * (std::f32::consts::TAU * ((block * 512 + i) % 48) as f32 / 48.0).sin();
///     }
/// #     let start = OutputFrame::new(Frame::new((block * 512) as u64), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     peak = rig.audio_output(out).plane(0).iter().fold(0.0, |p, x| p.max(x.abs()));
/// }
///
/// // +12 dB is a factor of about 3.98.
/// assert!((peak - 0.0398).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | then | a mono control input each: target, boost, cut, gate, attack, release |
/// | audio output 0 | the result, with the signal's channels |
///
/// There is no side-chain. The control inputs act at every sample. The volume always moves at the
/// attack and release times, so a new knob value does not click.
///
/// # Channels
///
/// The standard counts some speakers more than others, so the node needs a weight per channel. It
/// takes them from the speakers named by the [`ChannelMap`]. For other layouts use
/// [`with_weights`](Self::with_weights).
///
/// # Latency, tail and idle
///
/// There is no latency. The gain lags the sound, since it is measured from what has played.
///
/// In a pause the gain stays where it is. A leveller at 0 dB rests once its 3 s window has emptied.
/// One at another gain rests once it has stopped moving, and keeps the gain. In an `f32` graph its
/// filter takes minutes to die away, so such a node does not rest in practice.
#[derive(Debug)]
pub struct Leveller<F> {
    map: ChannelMap,
    weights: Option<ChannelWeights>,
    cells: LevellerControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Leveller<F> {
    /// Creates a leveller for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// The channel weights follow the speakers of `map`, as ITU-R BS.1770-5 Annex 3 says: the
    /// low-frequency channel counts for nothing and a side speaker 1.41.
    ///
    /// A map that names no speakers (a discrete or ambisonic one) has no weights. The graph then
    /// refuses the node when it is added; use [`with_weights`](Self::with_weights) for it.
    ///
    /// See [`Leveller`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, LevellerControls) {
        Self::with_optional_weights(map, None)
    }

    /// Creates a leveller with your own weight for each channel, in channel order.
    ///
    /// The graph refuses the node when it is added if the number of weights is not the number of
    /// channels.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_dynamics::Leveller;
    /// use tutti_dsp_dynamics::{ChannelWeight, ChannelWeights};
    /// # use tutti_graph_node::{RenderConfig, testing::prepare_alone};
    ///
    /// let one = ChannelWeights::new([ChannelWeight::Unity]).unwrap();
    /// let (mut node, _knobs) = Leveller::<f32>::with_weights(ChannelMap::STEREO, one);
    /// // One weight for two channels is refused.
    /// assert!(prepare_alone(&mut node, &RenderConfig::default()).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_weights(map: ChannelMap, weights: ChannelWeights) -> (Self, LevellerControls) {
        Self::with_optional_weights(map, Some(weights))
    }

    fn with_optional_weights(
        map: ChannelMap,
        weights: Option<ChannelWeights>,
    ) -> (Self, LevellerControls) {
        let defaults = RunnerControls::default();
        let controls = LevellerControls {
            target: Param::new(defaults.target),
            max_boost: Param::new(defaults.max_boost),
            max_cut: Param::new(defaults.max_cut),
            gate: Param::new(defaults.gate),
            attack: Param::new(defaults.times.attack()),
            release: Param::new(defaults.times.release()),
        };
        let node = Self {
            map,
            weights,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the target, boost, cut, gate, attack and release, in that order.
fn aim(values: [f64; 6]) -> RunnerControls {
    let [target, max_boost, max_cut, gate, attack, release] = values;
    RunnerControls {
        target: Db::new(target),
        max_boost: Db::new(max_boost),
        max_cut: Db::new(max_cut),
        gate: Db::new(gate),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
    }
}

impl<F: Float> Node<F> for Leveller<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let weights = match &self.weights {
            Some(weights) => weights.clone(),
            None => channel_weights(&self.map).map_err(PrepareError::failed)?,
        };
        let channels = self.map.channels().count();
        if weights.as_slice().len() != channels {
            return Err(PrepareError::failed(WeightCount {
                weights: weights.as_slice().len(),
                channels,
            }));
        }
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let cells = &self.cells;
        let level = -MAX_THRESHOLD..=MAX_THRESHOLD;
        let range = Db::UNITY..=RunnerControls::MAX_RANGE;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let target = Control::declare(&mut ports, cells.target.clone(), LinearLaw, level.clone());
        let max_boost = Control::declare(
            &mut ports,
            cells.max_boost.clone(),
            LinearLaw,
            range.clone(),
        );
        let max_cut = Control::declare(&mut ports, cells.max_cut.clone(), LinearLaw, range);
        let gate = Control::declare(&mut ports, cells.gate.clone(), LinearLaw, level);
        let attack = Control::declare(&mut ports, cells.attack.clone(), OctaveLaw, seconds.clone());
        let release = Control::declare(&mut ports, cells.release.clone(), OctaveLaw, seconds);
        let out = ports.audio_output(self.map);
        let designed = [
            target.value(),
            max_boost.value(),
            max_cut.value(),
            gate.value(),
            attack.value(),
            release.value(),
        ];
        let mut leveller =
            Runner::new(cx.config().sample_rate(), &weights).map_err(PrepareError::failed)?;
        leveller.retarget_clamped(&aim(designed));
        let latency = leveller.latency();
        ports.set_latency(latency);
        let processor = LevellerProcessor {
            leveller,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            target,
            max_boost,
            max_cut,
            gate,
            attack,
            release,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct LevellerProcessor<F: Float> {
    leveller: Runner<F>,
    designed: DesignedValues<6>,
    idle: Idle,
    signal: AudioInput,
    target: Control<Db>,
    max_boost: Control<Db>,
    max_cut: Control<Db>,
    gate: Control<Db>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for LevellerProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.leveller.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.target.is_silent(&inputs)
                && self.max_boost.is_silent(&inputs)
                && self.max_cut.is_silent(&inputs)
                && self.gate.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid || (adding && start == 0) {
                    let values = [
                        self.target.value(),
                        self.max_boost.value(),
                        self.max_cut.value(),
                        self.gate.value(),
                        self.attack.value(),
                        self.release.value(),
                    ];
                    if self.designed.update(values) {
                        self.leveller.retarget_clamped(&aim(values));
                        // The gain can aim elsewhere for the new values.
                        self.idle.end_report();
                    }
                }
                let range = cell.range;
                let signals = LevellerSignals {
                    target: self.target.modulation(&inputs, range.clone()),
                    max_boost: self.max_boost.modulation(&inputs, range.clone()),
                    max_cut: self.max_cut.modulation(&inputs, range.clone()),
                    gate: self.gate.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.leveller.process(signals, block)
                });
            }
        }
        // A gain a programme cut stays cut through silence: a leveller at 0 dB rests once its
        // tail has run, and one that is not reports when the runner says it is at rest.
        if quiet {
            let tail = if self.leveller.gain().get() == 0.0 {
                self.leveller.gain_tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.leveller,
            Runner::is_at_rest,
            // Not cleared. The window now holds 3 s of silence, and the next reading averages the
            // sound that comes back with it. A cleared window would hold the new sound alone, and
            // a quiet programme would be boosted at once where a leveller called all along waits.
            |_| {},
        ) {
            io.report_idle();
        }
    }
}
