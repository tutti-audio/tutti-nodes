//! The envelope node.

use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Law, Offset};
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{
    EnvelopeCurve, EnvelopeDesign, EnvelopePace, EnvelopeSignals, EnvelopeStages,
};
use tutti_graph_node::{
    AudioInput, AudioInputs, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Normalized, SampleRate, Seconds, Tail};

/// The frames between two reads of the stage cells: the step of the control grid.
pub const GRID: usize = 16;

/// The longest time a stage cell reads as, 60 s.
pub const MAX_STAGE_TIME: Seconds = Seconds::new(60.0);

/// The cells an app writes to move an [`Envelope`]; clones share the cells.
///
/// A time is clamped to 0 up to [`MAX_STAGE_TIME`] and the sustain level to 0 up to 1, where the
/// node reads them; a cell keeps what was written. A time of 0 is a stage that takes no frame.
#[derive(Clone, Debug)]
pub struct EnvelopeControls {
    /// Silence before the attack. A control input adds seconds to it.
    pub delay: Param<Seconds>,
    /// The time of a rise from silence to 1. A control input adds seconds to it.
    pub attack: Param<Seconds>,
    /// The time at 1 between the attack and the decay. A control input adds seconds to it.
    pub hold: Param<Seconds>,
    /// The decay's time (see [`EnvelopePace`]). A control input adds seconds to it.
    pub decay: Param<Seconds>,
    /// The level kept while the gate stays high. A control input adds to it.
    pub sustain: Param<Normalized>,
    /// The release's time (see [`EnvelopePace`]). A control input adds seconds to it.
    pub release: Param<Seconds>,
}

/// The envelope of a synthesizer voice over tutti-dsp-synthesis' `Envelope`: a gate and a trigger
/// signal in, the level out.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the gate, mono;
/// 2. audio input 1: the trigger, mono;
/// 3. audio inputs 2 to 7: the control inputs of the delay, the attack, the hold, the decay, the
///    sustain and the release, mono, each an offset added to its cell (seconds, and a level);
/// 4. audio output 0: the level, mono, 0 to 1.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Gate and trigger
///
/// The gate and the trigger have no cell: a frame at 0.5 or above is high, one below it is low and
/// a NaN keeps the state of the frame before. Both are low before the first frame. At the frame the
/// gate rises an idle envelope starts at its delay and a sounding one attacks from its level; at
/// the first low frame it releases. A rising trigger while the gate is high attacks again from the
/// level, so two notes with no gap between them can be told apart. Both act on their own frame:
/// with an attack of `A` frames and a gate that rises at frame `k`, the level at frame `k + i` is
/// `i / A`.
///
/// # Stages
///
/// The stages, their curves and what a change to a running stage does are those of the dsp
/// envelope (`tutti_dsp_synthesis::Envelope`). The attack, decay, sustain and release control
/// inputs are read at every frame. The cells, and the delay and hold control inputs, are read at
/// every frame that is a multiple of [`GRID`] counted from frame 0 of the graph's outputs, so the
/// output does not depend on where the blocks were cut.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once the release has ended, its last block is all
/// zeros and the gate, the trigger and every control input are silent: the envelope is idle then
/// and stays at 0, with nothing to clear. A block of zeros is marked silent. A write to a cell
/// wakes a skipped node (`Processor::wakes`); it is heard from the next rise of the gate.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_envelope::{Envelope, EnvelopeCurve, EnvelopePace, Law};
/// use tutti_units::{Db, Normalized, Seconds};
///
/// let (envelope, controls) = Envelope::<f32>::new(
///     Seconds::new(0.005),
///     Seconds::new(0.3),
///     Normalized::new(0.4).unwrap(),
///     Seconds::new(0.5),
/// );
/// let mut envelope = envelope
///     .with_attack_curve(Law::Linear)
///     .with_release_curve(EnvelopeCurve::db_linear(Db::new(60.0)).unwrap())
///     .with_pace(EnvelopePace::Stage);
/// controls.delay.store(Seconds::new(0.01));
/// let (declaration, _processor) = prepare_alone(&mut envelope, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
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
    /// An envelope of straight lines with these times and this sustain level, no delay and no
    /// hold, and the cells that move it. A decay or release time is what a fall over the whole
    /// scale takes ([`EnvelopePace::FullScale`]).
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

    /// The attack along `law` in place of a straight line.
    #[must_use]
    pub const fn with_attack_curve(mut self, law: Law) -> Self {
        self.shape.attack = law;
        self
    }

    /// The decay along `curve`.
    #[must_use]
    pub const fn with_decay_curve(mut self, curve: EnvelopeCurve) -> Self {
        self.shape.decay = curve;
        self
    }

    /// The release along `curve`.
    #[must_use]
    pub const fn with_release_curve(mut self, curve: EnvelopeCurve) -> Self {
        self.shape.release = curve;
        self
    }

    /// What the decay and release times measure.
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
            idle: Idle::new(Tail::Unknown),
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
