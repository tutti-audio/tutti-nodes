//! The gate and the downward expander nodes.

use crate::key::{KeyFilterCells, KeyFilterPorts, key_filter};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_dynamics::{
    GAIN_RAMP, Gate as Runner, GateControls as RunnerControls, GateSignals, MAX_RANGE,
    MAX_THRESHOLD,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
    RenderConfig,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Seconds, Tail};

/// The frames between two reads of the cells and the ratio's control input, at every frame that is
/// a multiple of it.
const GRID: usize = 16;

/// The knobs of a [`Gate`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct GateControls {
    /// The level at or above which the gate opens, in dB. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    pub threshold: Param<Db>,
    /// How fast the gate opens, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast the gate closes, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
    /// How long the gate stays open after the sound falls under the threshold.
    ///
    /// It stops the gate from fluttering between words. A control input adds seconds.
    /// It is never below 0.
    pub hold: Param<Seconds>,
    /// The gain of a closed gate, in dB: 0 or under. A control input adds dB.
    ///
    /// It is kept from -400 dB to 0 dB.
    pub range: Param<Db>,
}

/// The knobs of an [`Expander`].
///
/// They are those of [`GateControls`], with the same ranges, and a ratio.
#[derive(Clone, Debug, Controls)]
pub struct ExpanderControls {
    /// The level under which the signal is turned down, in dB. A control input adds dB.
    pub threshold: Param<Db>,
    /// How steeply it turns down: the gain falls `ratio - 1` dB for each dB under the threshold.
    ///
    /// 1 does nothing, and it is never lower. A control input moves it in octaves.
    pub ratio: Param<CompressionRatio>,
    /// How fast the volume comes back up, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast the volume goes down, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
    /// How long it stays open after the sound falls under the threshold. A control input adds
    /// seconds.
    /// It is never below 0.
    pub hold: Param<Seconds>,
    /// The most it turns down, as a gain in dB: 0 or under. A control input adds dB.
    pub range: Param<Db>,
}

/// The cells and the shape a gate and an expander share.
#[derive(Debug)]
struct Cells {
    map: ChannelMap,
    key: Key,
    threshold: Param<Db>,
    ratio: Option<Param<CompressionRatio>>,
    attack: Param<Seconds>,
    release: Param<Seconds>,
    hold: Param<Seconds>,
    range: Param<Db>,
    filter: Option<KeyFilterCells>,
}

impl Cells {
    fn prepare<F: Float>(
        &self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let threshold = Control::declare(
            &mut ports,
            self.threshold.clone(),
            LinearLaw,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = self.ratio.clone().map(|cell| {
            Control::declare(
                &mut ports,
                cell,
                OctaveLaw,
                CompressionRatio::MIN..=CompressionRatio::MAX,
            )
        });
        let attack = Control::declare(&mut ports, self.attack.clone(), OctaveLaw, seconds.clone());
        let release =
            Control::declare(&mut ports, self.release.clone(), OctaveLaw, seconds.clone());
        let hold = Control::declare(&mut ports, self.hold.clone(), LinearLaw, seconds);
        let range = Control::declare(
            &mut ports,
            self.range.clone(),
            LinearLaw,
            -MAX_RANGE..=Db::UNITY,
        );
        let filter = self
            .filter
            .as_ref()
            .map(|f| f.declare::<F>(&mut ports, rate));
        let out = ports.audio_output(self.map);
        let [cutoff, quality] = filter.as_ref().map_or([0.0; 2], KeyFilterPorts::values);
        let designed = [
            threshold.value(),
            ratio.as_ref().map_or(0.0, Control::value),
            attack.value(),
            release.value(),
            hold.value(),
            range.value(),
            cutoff,
            quality,
        ];
        let mut gate = Runner::new(self.map.channels(), rate, GAIN_RAMP.to_samples_ceil(rate));
        gate.retarget_clamped(&aim(designed, ratio.is_some(), filter.as_ref()));
        gate.jump_to_target();
        let latency = gate.latency();
        ports.set_latency(latency);
        let processor = GateProcessor {
            gate,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            key,
            threshold,
            ratio,
            attack,
            release,
            hold,
            range,
            filter,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// The dsp controls for the threshold, ratio (read only for an expander), attack, release, hold,
/// range and the key filter's cutoff and quality, in that order.
fn aim(values: [f64; 8], expands: bool, filter: Option<&KeyFilterPorts>) -> RunnerControls {
    let [
        threshold,
        ratio,
        attack,
        release,
        hold,
        range,
        cutoff,
        quality,
    ] = values;
    RunnerControls {
        threshold: Db::new(threshold),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
        hold: Seconds::new(hold),
        range: Db::new(range),
        ratio: expands.then(|| CompressionRatio::clamped(ratio)),
        key_filter: key_filter(filter, [cutoff, quality]),
    }
}

/// A noise gate: silences the sound while it is quieter than a threshold.
///
/// Use it to remove hiss and breaths between words. At or over the *threshold* the gate is open and
/// the sound passes. Under it the gate waits for the *hold* time and then closes to the *range*, a
/// very low gain. One gain, decided by the loudest channel, applies to every channel.
/// Whatever the key does, the gain stays between the range and 0 dB.
///
/// It starts at -40 dB, an attack of 1 ms, a release of 100 ms, a hold of 10 ms and a range of
/// -80 dB.
///
/// # Examples
///
/// A sound at -60 dB is under the threshold, and one at -6 dB is over it:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Gate, Key};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let play = |level: f32| -> Result<f32, Box<dyn std::error::Error>> {
///     let (mut gate, _knobs) = Gate::<f32>::new(ChannelMap::MONO, Key::Own);
///     let mut rig = NodeRig::prepare(&mut gate, RenderConfig::default())?;
///     let [signal, ..] = rig.declaration().audio_inputs().indices::<6>()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     rig.audio_input_mut(signal).plane_mut(0).fill(level);
/// #     let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     Ok(rig.audio_output(out).plane(0)[511])
/// };
///
/// assert!((play(0.5)? - 0.5).abs() < 0.001); // open
/// assert!(play(0.001)? < 0.000_001); // closed: 80 dB down
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | only with [`Key::SideChain`]: the key, with the signal's channels |
/// | then | a mono control input each: threshold, attack, release, hold, range |
/// | then | only with a key filter: cutoff and quality |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Changing settings while it plays
///
/// The control inputs act at every sample, except the key filter's, which are read every 16. A new
/// hold applies from the next sample the gate is open. The range knob glides over 5 ms.
/// The key filter's knobs take effect at once.
///
/// # Latency, tail and idle
///
/// There is no latency. A gate that closes on silence rests once its hold and release are over. One
/// that silence leaves open or part open (a threshold of -144 dB or less, or an [`Expander`]) rests
/// once it has stopped moving, and keeps that gain.
/// It does not rest while the range is still gliding.
///
/// With a key filter, the rest time assumes a key within full scale.
///
/// # Added while it plays
///
/// A gate or expander added while the graph plays starts where silence would have left it: closed,
/// or open if its threshold lets silence open it. One that is there from the first frame starts
/// closed.
#[derive(Debug)]
pub struct Gate<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Gate<F> {
    /// Creates a gate for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// `key` says what it listens to. See [`Gate`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, GateControls) {
        let controls = GateControls {
            threshold: Param::new(Db::new(-40.0)),
            attack: Param::new(Seconds::new(0.001)),
            release: Param::new(Seconds::new(0.1)),
            hold: Param::new(Seconds::new(0.01)),
            range: Param::new(Db::new(-80.0)),
        };
        let node = Self {
            cells: Cells {
                map,
                key,
                threshold: controls.threshold.clone(),
                ratio: None,
                attack: controls.attack.clone(),
                release: controls.release.clone(),
                hold: controls.hold.clone(),
                range: controls.range.clone(),
                filter: None,
            },
            float: PhantomData,
        };
        (node, controls)
    }

    /// Makes the gate listen through a filter, and returns the filter's knobs.
    ///
    /// The sound you hear is not filtered. See
    /// [`Compressor::with_key_filter`](crate::Compressor::with_key_filter) for an example.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for Gate<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare(cx.config())
    }
}

/// A gentle gate: turns quiet sound down by a ratio, not all the way.
///
/// For each dB the sound is under the threshold, it loses a further `ratio - 1` dB, down to the
/// *range*. So it lowers background noise without cutting it off.
///
/// It starts at -40 dB, 2:1, an attack of 1 ms, a release of 100 ms, a hold of 10 ms and a range of
/// -80 dB.
///
/// # Examples
///
/// A sound at -50 dB is 10 dB under the threshold. At 2:1 it loses 10 dB more:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Expander, Key};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut expander, _knobs) = Expander::<f32>::new(ChannelMap::MONO, Key::Own);
///
/// let mut rig = NodeRig::prepare(&mut expander, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<7>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.003_162); // -50 dB
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// // -60 dB is 0.001.
/// assert!((rig.audio_output(out).plane(0)[511] - 0.001).abs() < 0.000_05);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | only with [`Key::SideChain`]: the key, with the signal's channels |
/// | then | a mono control input each: threshold, ratio, attack, release, hold, range |
/// | then | only with a key filter: cutoff and quality |
/// | audio output 0 | the result, with the signal's channels |
///
/// The ratio's control input is read every 16 samples. Latency, resting and the other settings are
/// as for [`Gate`].
#[derive(Debug)]
pub struct Expander<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Expander<F> {
    /// Creates an expander for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// See [`Expander`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, ExpanderControls) {
        let controls = ExpanderControls {
            threshold: Param::new(Db::new(-40.0)),
            ratio: Param::new(CompressionRatio::clamped(2.0)),
            attack: Param::new(Seconds::new(0.001)),
            release: Param::new(Seconds::new(0.1)),
            hold: Param::new(Seconds::new(0.01)),
            range: Param::new(Db::new(-80.0)),
        };
        let node = Self {
            cells: Cells {
                map,
                key,
                threshold: controls.threshold.clone(),
                ratio: Some(controls.ratio.clone()),
                attack: controls.attack.clone(),
                release: controls.release.clone(),
                hold: controls.hold.clone(),
                range: controls.range.clone(),
                filter: None,
            },
            float: PhantomData,
        };
        (node, controls)
    }

    /// Makes the expander listen through a filter, and returns the filter's knobs.
    ///
    /// See [`Compressor::with_key_filter`](crate::Compressor::with_key_filter) for an example.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for Expander<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare(cx.config())
    }
}

struct GateProcessor<F: Float> {
    gate: Runner<F>,
    designed: DesignedValues<8>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Option<Control<CompressionRatio>>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    hold: Control<Seconds>,
    range: Control<Db>,
    filter: Option<KeyFilterPorts>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for GateProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        // A gate has nothing to move over skipped frames: it does not report with a ramp going.
        let _ = self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.threshold.is_silent(&inputs)
                && self.ratio.as_ref().is_none_or(|c| c.is_silent(&inputs))
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.hold.is_silent(&inputs)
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
                        self.ratio
                            .as_ref()
                            .map_or(0.0, |c| c.value_at(&inputs, start)),
                        self.attack.value(),
                        self.release.value(),
                        self.hold.value(),
                        self.range.value(),
                        cutoff,
                        quality,
                    ];
                    if self.designed.update(values) {
                        self.gate.retarget_clamped(&aim(
                            values,
                            self.ratio.is_some(),
                            self.filter.as_ref(),
                        ));
                        // A gate can rest elsewhere for the new values, over a ramp.
                        self.idle.end_report();
                    }
                    if at_once {
                        // Added as the sound plays: where silence leaves it, for these knobs.
                        self.gate.reset();
                    }
                }
                let range = cell.range;
                let signals = GateSignals {
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                    hold: self.hold.modulation(&inputs, range.clone()),
                    range: self.range.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.gate.process(signals, key, block)
                });
            }
        }
        if quiet {
            // A gate that closes on silence is cleared to closed when the tail has run; one that
            // opens on silence (or, as an expander, rests part open) is at rest when the runner
            // says so.
            let tail = if self.gate.rest() == 0.0 {
                self.gate.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        self.idle.set_ramping(self.gate.is_range_ramping());
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.gate,
            Runner::is_at_rest,
            // A reset would end a glide.
            |gate| {
                if !StatefulProcessor::is_ramping(gate) {
                    gate.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}
