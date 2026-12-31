//! The compressor node.

use crate::key::{KeyFilterCells, KeyFilterPorts, key_filter};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_dynamics::{
    CompressorCurve, Dynamics, DynamicsControls, DynamicsSignals, GAIN_RAMP, MAX_MAKEUP,
    MAX_THRESHOLD,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Seconds, Tail};

/// The frames between two reads of the cells and the ratio's control input, at every frame that is
/// a multiple of it.
const GRID: usize = 16;

/// The knobs of a [`Compressor`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct CompressorControls {
    /// The level above which the signal is turned down, in dB. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    pub threshold: Param<Db>,
    /// How hard it holds back: at 4, every 4 dB over the threshold comes out as 1 dB.
    ///
    /// 1 does nothing, and it is never lower. A control input moves it in octaves: +1 doubles it.
    pub ratio: Param<CompressionRatio>,
    /// How fast the volume comes down when the sound gets loud, as a time constant.
    ///
    /// Zero or more. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// How fast the volume comes back, as a time constant.
    ///
    /// Zero or more. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// A gain in dB added afterwards, to make up for what was turned down.
    ///
    /// It is kept within 400 dB either way. A control input adds dB.
    pub makeup: Param<Db>,
}

/// A compressor: turns loud parts down, to even out a voice or an instrument.
///
/// The level where it starts is the *threshold*, and how hard it holds back is the *ratio*. The
/// corner between them is sharp (a *hard knee*). One gain is applied to every channel, so a stereo
/// image does not move.
///
/// It starts at -18 dB, 4:1, an attack of 10 ms, a release of 100 ms and no makeup.
///
/// # Examples
///
/// A constant signal at full scale (0 dB) is 20 dB over a threshold of -20 dB. At 4:1 it comes out
/// 5 dB over, so it drops by 15 dB:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Compressor, Key};
/// use tutti_units::{Db, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut compressor, knobs) = Compressor::<f32>::new(ChannelMap::MONO, Key::Own);
/// knobs.threshold.store(Db::new(-20.0));
/// knobs.attack.store(Seconds::ZERO); // react at once
///
/// let mut rig = NodeRig::prepare(&mut compressor, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<6>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(256), start)?;
///
/// // -15 dB is a factor of about 0.178.
/// assert!((rig.audio_output(out).plane(0)[255] - 0.178).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one that ducks music under a voice, through a side-chain.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | only with [`Key::SideChain`]: the key, with the signal's channels |
/// | then | a mono control input each: threshold, ratio, attack, release, makeup |
/// | then | only with a key filter: cutoff and quality |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Changing settings while it plays
///
/// The threshold, makeup and time inputs act at every sample; the ratio's and the key filter's
/// every 16 samples. The makeup knob glides over 5 ms. The key filter's knobs take effect at once,
/// as the filter is not heard.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests after silence, once its release has faded to 120 dB down and
/// any glide of the makeup is over.
/// A compressor that has only heard silence rests at once.
///
/// With a key filter, the rest time assumes a key within full scale. A louder key can still be
/// ringing when the node rests, and that ring is dropped.
#[derive(Debug)]
pub struct Compressor<F> {
    map: ChannelMap,
    key: Key,
    threshold: Param<Db>,
    ratio: Param<CompressionRatio>,
    attack: Param<Seconds>,
    release: Param<Seconds>,
    makeup: Param<Db>,
    filter: Option<KeyFilterCells>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Compressor<F> {
    /// Creates a compressor for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// `key` says what it listens to. See [`Compressor`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, CompressorControls) {
        let controls = CompressorControls {
            threshold: Param::new(Db::new(-18.0)),
            ratio: Param::new(CompressionRatio::clamped(4.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            makeup: Param::new(Db::new(0.0)),
        };
        let node = Self {
            map,
            key,
            threshold: controls.threshold.clone(),
            ratio: controls.ratio.clone(),
            attack: controls.attack.clone(),
            release: controls.release.clone(),
            makeup: controls.makeup.clone(),
            filter: None,
            float: PhantomData,
        };
        (node, controls)
    }

    /// Makes the compressor listen through a filter, and returns the filter's knobs.
    ///
    /// The sound you hear is not filtered.
    ///
    /// # Examples
    ///
    /// A high-pass keeps very low sound from driving the compressor. A constant signal, the lowest
    /// of all, then passes untouched:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_dynamics::{Compressor, Key, KeyFilterKind};
    /// use tutti_units::{Db, Seconds};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    ///
    /// let (compressor, knobs) = Compressor::<f32>::new(ChannelMap::MONO, Key::Own);
    /// let (mut compressor, _filter) = compressor.with_key_filter(KeyFilterKind::HighPass);
    /// knobs.threshold.store(Db::new(-20.0));
    /// knobs.release.store(Seconds::new(0.001));
    ///
    /// let mut rig = NodeRig::prepare(&mut compressor, RenderConfig::default())?;
    /// let [signal, ..] = rig.declaration().audio_inputs().indices::<8>()?;
    /// let [out] = rig.declaration().audio_outputs().indices()?;
    /// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
    /// for block in 0..20 {
    /// #     let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
    ///     rig.run(Samples::new(512), start)?;
    /// }
    ///
    /// assert!((rig.audio_output(out).plane(0)[511] - 1.0).abs() < 0.001);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.filter = Some(filter);
        (self, controls)
    }
}

/// The dsp controls for the threshold, ratio, attack, release, makeup and the key filter's cutoff
/// and quality, in that order.
fn aim(values: [f64; 7], filter: Option<&KeyFilterPorts>) -> DynamicsControls<CompressorCurve> {
    let [threshold, ratio, attack, release, makeup, cutoff, quality] = values;
    let curve = CompressorCurve::clamped(
        Db::new(threshold),
        Some(CompressionRatio::clamped(ratio)),
        Db::new(0.0),
    );
    let mut controls = DynamicsControls::new(curve);
    controls.times = Ballistics::clamped(Seconds::new(attack), Seconds::new(release));
    controls.makeup = Db::new(makeup);
    controls.key_filter = key_filter(filter, [cutoff, quality]);
    controls
}

impl<F: Float> Node<F> for Compressor<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let threshold = Control::declare(
            &mut ports,
            self.threshold.clone(),
            LinearLaw,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = Control::declare(
            &mut ports,
            self.ratio.clone(),
            OctaveLaw,
            CompressionRatio::MIN..=CompressionRatio::MAX,
        );
        let attack = Control::declare(
            &mut ports,
            self.attack.clone(),
            OctaveLaw,
            Seconds::ZERO..=Seconds::new(f64::MAX),
        );
        let release = Control::declare(
            &mut ports,
            self.release.clone(),
            OctaveLaw,
            Seconds::ZERO..=Seconds::new(f64::MAX),
        );
        let makeup = Control::declare(
            &mut ports,
            self.makeup.clone(),
            LinearLaw,
            -MAX_MAKEUP..=MAX_MAKEUP,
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
            cutoff,
            quality,
        ];
        let mut dynamics = Dynamics::new(
            self.map.channels(),
            rate,
            GAIN_RAMP.to_samples_ceil(rate),
            CompressorCurve::default(),
        );
        dynamics.retarget_clamped(&aim(designed, filter.as_ref()));
        dynamics.jump_to_target();
        let latency = dynamics.latency();
        ports.set_latency(latency);
        let processor = CompressorProcessor {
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
            filter,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct CompressorProcessor<F: Float> {
    dynamics: Dynamics<F, CompressorCurve>,
    designed: DesignedValues<7>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    makeup: Control<Db>,
    filter: Option<KeyFilterPorts>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for CompressorProcessor<F> {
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
                        cutoff,
                        quality,
                    ];
                    if self.designed.update(values) {
                        self.dynamics
                            .retarget_clamped(&aim(values, self.filter.as_ref()));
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
            self.idle.set_tail(self.dynamics.tail(Idle::FLOOR));
        }
        // The clear takes a makeup ramp to its aim at once: it waits for the ramp.
        self.idle.set_ramping(self.dynamics.is_makeup_ramping());
        // Cleared once: `advance` moves the makeup of a cleared compressor on.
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
