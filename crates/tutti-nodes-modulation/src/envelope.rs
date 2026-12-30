//! The envelope node.

use crate::GRID;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Law, Offset};
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{
    EnvelopeCurve, EnvelopeDesign, EnvelopePace, EnvelopeSignals, EnvelopeStages,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioInputs, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Normalized, SampleRate, Seconds, Tail};

/// The longest time a stage of an [`Envelope`] can have: 60 seconds.
pub const MAX_STAGE_TIME: Seconds = Seconds::new(60.0);

/// The knobs of an [`Envelope`]: the times of its stages and its sustain level.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits a time to 0 up to [`MAX_STAGE_TIME`] and the level to 0 up to 1 when it reads
/// them; a knob keeps what you wrote. A time of 0 skips the stage.
#[derive(Clone, Debug, Controls)]
pub struct EnvelopeControls {
    /// Silence before the attack. A control input adds seconds to it.
    pub delay: Param<Seconds>,
    /// How long the rise from 0 to 1 takes. A control input adds seconds to it.
    pub attack: Param<Seconds>,
    /// How long it stays at 1 after the attack. A control input adds seconds to it.
    pub hold: Param<Seconds>,
    /// How long the fall to the sustain level takes. A control input adds seconds to it.
    ///
    /// [`EnvelopePace`] says what the time measures.
    pub decay: Param<Seconds>,
    /// The level it stays at while the gate is high. A control input adds to it.
    pub sustain: Param<Normalized>,
    /// How long the fall to silence takes. A control input adds seconds to it.
    ///
    /// [`EnvelopePace`] says what the time measures.
    pub release: Param<Seconds>,
}

/// The shape of a note: a level that rises when a key goes down and falls when it comes up.
///
/// It is the *delay, attack, hold, decay, sustain, release* envelope of a synthesizer. You wire in
/// a *gate*, a signal that is 1 while the key is down, and take out a level from 0 to 1. Wire that
/// level into the `Vca` node of `tutti-nodes-gain` to shape a sound, or into a control input.
///
/// The stages and their curves are those of `tutti_dsp_synthesis::Envelope`.
///
/// # Gate and trigger
///
/// A gate or trigger sample of 0.5 or more is *high*, one below is *low*, and a NaN keeps the state
/// of the sample before. Both start low.
///
/// - The gate going high starts the envelope, after the delay. If it is still sounding, it attacks
///   again from its level.
/// - The gate going low releases it.
/// - The *trigger* going high while the gate is high attacks again from the level. It tells two
///   notes apart when there is no gap between them.
///
/// Each acts on its own frame.
///
/// # Choosing the settings
///
/// [`new`](Self::new) takes attack, decay, sustain and release, all as straight lines, with no
/// delay and no hold. The `with_` methods change the curves and what the times measure. Delay and
/// hold are set through [`EnvelopeControls`].
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the gate, mono |
/// | audio input 1 | the trigger, mono |
/// | audio inputs 2 to 7 | control inputs for delay, attack, hold, decay, sustain, release, mono |
/// | audio output 0 | the level, mono, 0 to 1 |
///
/// Each control input is added to its knob, in seconds, or as a level for the sustain.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests once the release has ended, its output is all zeros and
/// every input is silent. A block of zeros is marked silent. Writing a knob wakes it, and the new
/// value is heard from the next note.
///
/// # When changes take effect
///
/// The control inputs of attack, decay, sustain and release are read at every frame. The knobs, and
/// the inputs of delay and hold, are read every [`GRID`] frames (16), so the output
/// does not depend on the block length.
///
/// # Examples
///
/// A key down for 10 ms, with a 5 ms attack:
///
/// ```
/// use tutti_nodes_modulation::Envelope;
/// use tutti_units::{Normalized, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let half = Normalized::new(0.5).unwrap();
/// // Attack 5 ms, decay 10 ms (over the whole scale), sustain at one half, release 20 ms.
/// let (mut envelope, _controls) =
///     Envelope::<f32>::new(Seconds::new(0.005), Seconds::new(0.01), half, Seconds::new(0.02));
///
/// let mut rig = NodeRig::prepare(&mut envelope, RenderConfig::default())?;
/// let gate = rig.declaration().audio_inputs().iter().next().unwrap().0;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(gate).plane_mut(0).fill(1.0); // the key is down
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let level = rig.audio_output(out);
/// assert!((level.plane(0)[120] - 0.5).abs() < 1e-3); // halfway up the attack
/// assert!((level.plane(0)[240] - 1.0).abs() < 1e-3); // 5 ms: the top
/// assert!((level.plane(0)[511] - 0.5).abs() < 1e-3); // the sustain level
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Envelope<F> {
    cells: EnvelopeControls,
    shape: Curves,
    float: PhantomData<fn() -> F>,
}

/// What of a design is chosen when the node is built.
#[derive(Clone, Copy, Debug)]
struct Curves {
    attack: Law,
    decay: EnvelopeCurve,
    release: EnvelopeCurve,
    pace: EnvelopePace,
}

impl<F: Float> Envelope<F> {
    /// Creates an envelope with these times and sustain level, and the knobs that move them.
    ///
    /// All stages are straight lines, and there is no delay and no hold. The decay and release
    /// times are those a fall over the whole scale takes ([`EnvelopePace::FullScale`]), so a
    /// shorter fall takes less time.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_modulation::Envelope;
    /// use tutti_units::{Normalized, Seconds};
    ///
    /// let (_node, controls) = Envelope::<f32>::new(
    ///     Seconds::new(0.01),
    ///     Seconds::new(0.1),
    ///     Normalized::new(0.5).unwrap(),
    ///     Seconds::new(0.2),
    /// );
    /// controls.release.store(Seconds::new(1.0)); // ring longer
    /// assert_eq!(controls.delay.load(), Seconds::ZERO);
    /// ```
    #[must_use]
    pub fn new(
        attack: Seconds,
        decay: Seconds,
        sustain: Normalized,
        release: Seconds,
    ) -> (Self, EnvelopeControls) {
        let controls = EnvelopeControls {
            delay: Param::new(Seconds::ZERO),
            attack: Param::new(attack),
            hold: Param::new(Seconds::ZERO),
            decay: Param::new(decay),
            sustain: Param::new(sustain),
            release: Param::new(release),
        };
        let node = Self {
            cells: controls.clone(),
            shape: Curves {
                attack: Law::Linear,
                decay: EnvelopeCurve::LINEAR,
                release: EnvelopeCurve::LINEAR,
                pace: EnvelopePace::FullScale,
            },
            float: PhantomData,
        };
        (node, controls)
    }

    /// Makes the attack rise along `law` instead of a straight line.
    ///
    /// # Examples
    ///
    /// The other `with_` methods are shown beside it:
    ///
    /// ```
    /// use tutti_nodes_modulation::{Envelope, EnvelopeCurve, EnvelopePace, Law};
    /// use tutti_units::{Db, Normalized, Seconds};
    ///
    /// let (envelope, _controls) = Envelope::<f32>::new(
    ///     Seconds::new(0.005),
    ///     Seconds::new(0.3),
    ///     Normalized::new(0.4).unwrap(),
    ///     Seconds::new(0.5),
    /// );
    /// // A fall of 60 dB sounds even to the ear.
    /// let falling = EnvelopeCurve::db_linear(Db::new(60.0)).unwrap();
    /// let _envelope = envelope
    ///     .with_attack_curve(Law::Linear)
    ///     .with_decay_curve(falling)
    ///     .with_release_curve(falling)
    ///     .with_pace(EnvelopePace::Stage); // each time is that of the whole stage
    /// ```
    #[must_use]
    pub const fn with_attack_curve(mut self, law: Law) -> Self {
        self.shape.attack = law;
        self
    }

    /// Makes the decay fall along `curve`.
    ///
    /// See [`with_attack_curve`](Self::with_attack_curve) for an example.
    #[must_use]
    pub const fn with_decay_curve(mut self, curve: EnvelopeCurve) -> Self {
        self.shape.decay = curve;
        self
    }

    /// Makes the release fall along `curve`.
    ///
    /// See [`with_attack_curve`](Self::with_attack_curve) for an example.
    #[must_use]
    pub const fn with_release_curve(mut self, curve: EnvelopeCurve) -> Self {
        self.shape.release = curve;
        self
    }

    /// Sets what the decay and release times measure.
    ///
    /// See [`with_attack_curve`](Self::with_attack_curve) for an example.
    #[must_use]
    pub const fn with_pace(mut self, pace: EnvelopePace) -> Self {
        self.shape.pace = pace;
        self
    }
}

/// The design of the six values `[delay, attack, hold, decay, sustain, release]`, in seconds but
/// for the sustain.
fn design(values: [f64; 6], curves: Curves, rate: SampleRate) -> EnvelopeDesign {
    let [delay, attack, hold, decay, sustain, release] = values;
    let stages = EnvelopeStages::new(
        Seconds::new(attack),
        Seconds::new(decay),
        Normalized::clamped(sustain),
        Seconds::new(release),
    )
    .with_delay(Seconds::new(delay))
    .with_hold(Seconds::new(hold))
    .with_attack_curve(curves.attack)
    .with_decay_curve(curves.decay)
    .with_release_curve(curves.release)
    .with_decay_pace(curves.pace)
    .with_release_pace(curves.pace);
    EnvelopeDesign::new(&stages, rate)
}

/// The controls of the stages.
struct Stages {
    delay: Control<Seconds>,
    attack: Control<Seconds>,
    hold: Control<Seconds>,
    decay: Control<Seconds>,
    sustain: Control<Normalized>,
    release: Control<Seconds>,
}

impl Stages {
    fn declare(ports: &mut Ports, cells: &EnvelopeControls) -> Self {
        let time = |ports: &mut Ports, cell: &Param<Seconds>| {
            Control::declare(
                ports,
                cell.clone(),
                Offset::Linear,
                Seconds::ZERO..=MAX_STAGE_TIME,
            )
        };
        let delay = time(ports, &cells.delay);
        let attack = time(ports, &cells.attack);
        let hold = time(ports, &cells.hold);
        let decay = time(ports, &cells.decay);
        let sustain = Control::declare(
            ports,
            cells.sustain.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let release = time(ports, &cells.release);
        Self {
            delay,
            attack,
            hold,
            decay,
            sustain,
            release,
        }
    }

    /// The cells.
    fn values(&self) -> [f64; 6] {
        [
            self.delay.value(),
            self.attack.value(),
            self.hold.value(),
            self.decay.value(),
            self.sustain.value(),
            self.release.value(),
        ]
    }

    /// The values the design is made from at `frame`: the cells, and the delay and the hold moved
    /// by their inputs. The other inputs are the dsp's to add, frame by frame.
    fn values_at<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 6] {
        let mut values = self.values();
        values[0] = self.delay.value_at(inputs, frame);
        values[2] = self.hold.value_at(inputs, frame);
        values
    }

    fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.delay.is_silent(inputs)
            && self.attack.is_silent(inputs)
            && self.hold.is_silent(inputs)
            && self.decay.is_silent(inputs)
            && self.sustain.is_silent(inputs)
            && self.release.is_silent(inputs)
    }

    fn signals<'b, F: Float>(
        &self,
        inputs: &AudioInputs<'_, 'b, F>,
        gate: &'b [F],
        trigger: &'b [F],
        frames: &Range<usize>,
    ) -> EnvelopeSignals<'b, F> {
        EnvelopeSignals {
            gate: &gate[frames.clone()],
            trigger: &trigger[frames.clone()],
            attack: self.attack.modulation(inputs, frames.clone()),
            decay: self.decay.modulation(inputs, frames.clone()),
            sustain: self.sustain.modulation(inputs, frames.clone()),
            release: self.release.modulation(inputs, frames.clone()),
        }
    }
}

impl<F: Float> Node<F> for Envelope<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let gate = ports.audio_input(ChannelMap::MONO);
        let trigger = ports.audio_input(ChannelMap::MONO);
        let stages = Stages::declare(&mut ports, &self.cells);
        let out = ports.audio_output(ChannelMap::MONO);
        let values = stages.values();
        let processor = EnvelopeProcessor {
            envelope: dsp::Envelope::new(design(values, self.shape, rate)),
            designed: DesignedValues::new(values),
            idle: Idle::new(Latency::ZERO, Tail::Unknown),
            stages,
            curves: self.shape,
            rate,
            gate,
            trigger,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct EnvelopeProcessor {
    envelope: dsp::Envelope,
    stages: Stages,
    curves: Curves,
    rate: SampleRate,
    designed: DesignedValues<6>,
    idle: Idle,
    gate: AudioInput,
    trigger: AudioInput,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for EnvelopeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.envelope.advance(self.idle.start_block(first, frames));
        let (quiet, silent);
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.gate)
                && inputs.is_silent(self.trigger)
                && self.stages.is_silent(&inputs);
            let gate = inputs.get(self.gate).plane(0);
            let trigger = inputs.get(self.trigger).plane(0);
            let mut out = outputs.get_mut(self.out);
            let level = out.plane_mut(0);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let values = if at_once {
                        self.stages.values()
                    } else {
                        self.stages.values_at(&inputs, start)
                    };
                    if self.designed.update(values) {
                        self.envelope
                            .retarget(design(values, self.curves, self.rate));
                    }
                }
                let signals = self.stages.signals(&inputs, gate, trigger, &cell.range);
                let sink = &mut level[cell.range];
                if self.envelope.process(signals, sink).is_err() {
                    sink.fill(F::ZERO);
                }
            }
            silent = level.iter().all(|&y| y == F::ZERO);
        }
        if silent {
            io.silence_audio_output(self.out);
        }
        // The envelope rests by being idle, not by a tail: there is no ring-out to count.
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.envelope,
            |envelope| envelope.is_idle() && silent,
            |_| {},
        ) {
            io.report_idle();
        }
    }
}
