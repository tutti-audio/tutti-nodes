//! The upward compressor and the upward expander nodes.

use crate::key::{KeyFilterCells, KeyFilterPorts, key_filter};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_dynamics::{
    Dynamics, DynamicsControls, DynamicsSignals, GAIN_RAMP, GainCurve, MAX_MAKEUP, MAX_RANGE,
    MAX_THRESHOLD, UpwardCompressorCurve, UpwardExpanderCurve,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
    RenderConfig,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Seconds, Tail};

/// The frames between two reads of the cells and the control inputs of the ratio and the range, at
/// every frame that is a multiple of it.
const GRID: usize = 16;

/// The knobs of an [`UpwardCompressor`] or an [`UpwardExpander`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct UpwardControls {
    /// The level the node acts from, in dB. A control input adds dB.
    ///
    /// An upward compressor lifts what is under it, an upward expander what is over it. It is kept
    /// from -144 dB (silence) to 400 dB.
    pub threshold: Param<Db>,
    /// How strongly it acts. 1 does nothing, and it is never lower. A control input moves it in
    /// octaves, never below 1.
    pub ratio: Param<CompressionRatio>,
    /// How fast the lift comes on, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast the lift goes away, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
    /// A gain in dB added afterwards, within 400 dB either way. A control input adds dB.
    pub makeup: Param<Db>,
    /// The most the node lifts, in dB: from 0 to 400. A control input adds dB, and the sum stays in
    /// that range.
    pub range: Param<Db>,
}

/// A curve the node builds from a threshold, a ratio and a range, with a hard knee.
trait Lift: GainCurve + Send + 'static {
    fn lift(threshold: Db, ratio: CompressionRatio, range: Db) -> Self;
}

impl Lift for UpwardCompressorCurve {
    fn lift(threshold: Db, ratio: CompressionRatio, range: Db) -> Self {
        Self::clamped(threshold, Some(ratio), Db::UNITY, range)
    }
}

impl Lift for UpwardExpanderCurve {
    fn lift(threshold: Db, ratio: CompressionRatio, range: Db) -> Self {
        Self::clamped(threshold, ratio, Db::UNITY, range)
    }
}

/// The cells and the shape the two nodes share.
#[derive(Debug)]
struct Cells {
    map: ChannelMap,
    key: Key,
    cells: UpwardControls,
    filter: Option<KeyFilterCells>,
}

impl Cells {
    fn new(map: ChannelMap, key: Key, threshold: Db) -> (Self, UpwardControls) {
        let controls = UpwardControls {
            threshold: Param::new(threshold),
            ratio: Param::new(CompressionRatio::clamped(2.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            makeup: Param::new(Db::new(0.0)),
            range: Param::new(Db::new(12.0)),
        };
        let cells = Self {
            map,
            key,
            cells: controls.clone(),
            filter: None,
        };
        (cells, controls)
    }

    fn prepare<F: Float, C: Lift>(
        &self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let cells = &self.cells;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let threshold = Control::declare(
            &mut ports,
            cells.threshold.clone(),
            LinearLaw,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = Control::declare(
            &mut ports,
            cells.ratio.clone(),
            OctaveLaw,
            CompressionRatio::MIN..=CompressionRatio::MAX,
        );
        let attack = Control::declare(&mut ports, cells.attack.clone(), OctaveLaw, seconds.clone());
        let release = Control::declare(&mut ports, cells.release.clone(), OctaveLaw, seconds);
        let makeup = Control::declare(
            &mut ports,
            cells.makeup.clone(),
            LinearLaw,
            -MAX_MAKEUP..=MAX_MAKEUP,
        );
        let range = Control::declare(
            &mut ports,
            cells.range.clone(),
            LinearLaw,
            Db::UNITY..=MAX_RANGE,
        );
        let filter = self
            .filter
            .as_ref()
            .map(|f| f.declare::<F>(&mut ports, rate));
        let out = ports.audio_output(self.map);
        let [cutoff, quality] = filter.as_ref().map_or([0.0; 2], KeyFilterPorts::values);
        let designed = [
            threshold.value(),
            ratio.value(),
            attack.value(),
            release.value(),
            makeup.value(),
            range.value(),
            cutoff,
            quality,
        ];
        let mut dynamics = Dynamics::new(
            self.map.channels(),
            rate,
            GAIN_RAMP.to_samples_ceil(rate),
            C::lift(Db::UNITY, CompressionRatio::MIN, Db::UNITY),
        );
        let controls = aim::<C>(designed, filter.as_ref());
        dynamics.retarget_clamped(&controls);
        dynamics.jump_to_target();
        let latency = dynamics.latency();
        ports.set_latency(latency);
        let processor = UpwardProcessor {
            dynamics,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            key,
            threshold,
            ratio,
            attack,
            release,
            makeup,
            range,
            filter,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// The dsp controls for the threshold, ratio, attack, release, makeup, range and the key filter's
/// cutoff and quality, in that order.
fn aim<C: Lift>(values: [f64; 8], filter: Option<&KeyFilterPorts>) -> DynamicsControls<C> {
    let [
        threshold,
        ratio,
        attack,
        release,
        makeup,
        range,
        cutoff,
        quality,
    ] = values;
    let curve = C::lift(
        Db::new(threshold),
        CompressionRatio::clamped(ratio),
        Db::new(range),
    );
    let mut controls = DynamicsControls::new(curve);
    controls.times = Ballistics::clamped(Seconds::new(attack), Seconds::new(release));
    controls.makeup = Db::new(makeup);
    controls.key_filter = key_filter(filter, [cutoff, quality]);
    controls
}

/// Turns quiet parts up, and leaves loud ones alone.
///
/// For each dB the sound is under the *threshold*, it gains `1 - 1/ratio` dB, but never more than
/// the *range*. Use it to bring up detail without touching the peaks. To turn loud parts down
/// instead, use [`Compressor`](crate::Compressor).
///
/// It starts at -40 dB, 2:1, an attack of 10 ms, a release of 100 ms, no makeup and a range of 12
/// dB.
///
/// # Examples
///
/// A sound at -40 dB is 20 dB under a threshold of -20 dB. At 2:1 it is lifted by 10 dB:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Key, UpwardCompressor};
/// use tutti_units::{Db, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut lift, knobs) = UpwardCompressor::<f32>::new(ChannelMap::MONO, Key::Own);
/// knobs.threshold.store(Db::new(-20.0));
/// knobs.attack.store(Seconds::ZERO);
///
/// let mut rig = NodeRig::prepare(&mut lift, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<7>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.01); // -40 dB
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// // -30 dB is about 0.0316.
/// assert!((rig.audio_output(out).plane(0)[511] - 0.0316).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | only with [`Key::SideChain`]: the key, with the signal's channels |
/// | then | a mono control input each: threshold, ratio, attack, release, makeup, range |
/// | then | only with a key filter: cutoff and quality |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Changing settings while it plays
///
/// The threshold, makeup and time inputs act at every sample; the others every 16. The makeup knob
/// glides over 5 ms.
/// The key filter's knobs take effect at once.
///
/// # Latency, tail and idle
///
/// There is no latency. Silence is under the threshold, so an upward compressor lifts it: after
/// silence the gain sits at the lift. The node rests once its gain has stopped moving, and keeps
/// it.
/// It does not rest while the makeup is still gliding.
///
/// With a threshold of -144 dB, a ratio of 1 or a range of 0, nothing is lifted, and the node rests
/// once its release is over. A key filter's rest time assumes a key within full scale.
///
/// # Added while it plays
///
/// A node added while the graph plays starts at 0 dB, as one there from the first frame does, and
/// the attack brings the lift in. So it has no lift already in: a quiet sound right after it is
/// added is not lifted yet, unlike through a node that heard the silence before it. A short attack
/// brings the lift in within the first cycles, also of a loud sound.
#[derive(Debug)]
pub struct UpwardCompressor<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> UpwardCompressor<F> {
    /// Creates an upward compressor for a signal with the channels of `map`, and its knobs.
    ///
    /// See [`UpwardCompressor`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, UpwardControls) {
        let (cells, controls) = Cells::new(map, key, Db::new(-40.0));
        (
            Self {
                cells,
                float: PhantomData,
            },
            controls,
        )
    }

    /// Makes the node listen through a filter, and returns the filter's knobs.
    ///
    /// See [`Compressor::with_key_filter`](crate::Compressor::with_key_filter) for an example.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for UpwardCompressor<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare::<F, UpwardCompressorCurve>(cx.config())
    }
}

/// Turns loud parts up, to restore punch.
///
/// For each dB the sound is over the *threshold*, it gains a further `ratio - 1` dB, but never more
/// than the *range*. It undoes some of what a compressor did.
///
/// It starts at -20 dB, 2:1, an attack of 10 ms, a release of 100 ms, no makeup and a range of 12
/// dB.
///
/// # Examples
///
/// A sound at -10 dB is 10 dB over the threshold. At 2:1 it is lifted by 10 dB, to full scale:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Key, UpwardExpander};
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut punch, knobs) = UpwardExpander::<f32>::new(ChannelMap::MONO, Key::Own);
/// knobs.attack.store(Seconds::ZERO);
///
/// let mut rig = NodeRig::prepare(&mut punch, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<7>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.316_2); // -10 dB
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// assert!((rig.audio_output(out).plane(0)[511] - 1.0).abs() < 0.01);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports, latency and idle
///
/// The ports, the knobs and the settings are those of [`UpwardCompressor`]. There is no latency,
/// and the node rests once its release is over, unless the threshold lets it lift silence.
#[derive(Debug)]
pub struct UpwardExpander<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> UpwardExpander<F> {
    /// Creates an upward expander for a signal with the channels of `map`, and its knobs.
    ///
    /// See [`UpwardExpander`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, UpwardControls) {
        let (cells, controls) = Cells::new(map, key, Db::new(-20.0));
        (
            Self {
                cells,
                float: PhantomData,
            },
            controls,
        )
    }

    /// Makes the node listen through a filter, and returns the filter's knobs.
    ///
    /// See [`Compressor::with_key_filter`](crate::Compressor::with_key_filter) for an example.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for UpwardExpander<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare::<F, UpwardExpanderCurve>(cx.config())
    }
}

struct UpwardProcessor<F: Float, C: Lift> {
    dynamics: Dynamics<F, C>,
    designed: DesignedValues<8>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    makeup: Control<Db>,
    range: Control<Db>,
    filter: Option<KeyFilterPorts>,
    out: AudioOutput,
}

impl<F: Float, C: Lift> Processor<F> for UpwardProcessor<F, C> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.dynamics.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.threshold.is_silent(&inputs)
                && self.ratio.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.makeup.is_silent(&inputs)
                && self.range.is_silent(&inputs)
                && self.filter.as_ref().is_none_or(|f| f.is_silent(&inputs));
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let [cutoff, quality] = self
                        .filter
                        .as_ref()
                        .map_or([0.0; 2], |f| f.values_at(&inputs, start));
                    let values = [
                        self.threshold.value(),
                        self.ratio.value_at(&inputs, start),
                        self.attack.value(),
                        self.release.value(),
                        self.makeup.value(),
                        self.range.value_at(&inputs, start),
                        cutoff,
                        quality,
                    ];
                    if self.designed.update(values) {
                        let controls = aim::<C>(values, self.filter.as_ref());
                        self.dynamics.retarget_clamped(&controls);
                        // A gain can rest elsewhere for the new values.
                        self.idle.end_report();
                    }
                    if at_once {
                        self.dynamics.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = DynamicsSignals {
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    makeup: self.makeup.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.dynamics.process(signals, key, block)
                });
            }
        }
        if quiet {
            // A gain that rests at 0 dB is cleared to it when the tail has run; one that rests
            // elsewhere is at rest when the runner says so.
            let tail = if self.dynamics.rest().get() == 0.0 {
                self.dynamics.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        // The clear takes a makeup ramp to its aim at once: it waits for the ramp.
        self.idle.set_ramping(self.dynamics.is_makeup_ramping());
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.dynamics,
            Dynamics::is_at_rest,
            // A reset would end a glide.
            |dynamics| {
                if !StatefulProcessor::is_ramping(dynamics) {
                    dynamics.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}
