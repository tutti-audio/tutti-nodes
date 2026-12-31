//! What the reverb nodes that take a pre-delay, a width and a wet level share: the stage around the
//! runner, the processor that drives both, and the cells of the three controls.

use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_delay_line::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_delay_line::{
    DELAY_SLEW, Delay, DelayControls, DelayLayout, DelaySignals, DelayTime,
};
use tutti_dsp_interpolation::{Modulation, Offset, Ramp};
use tutti_dsp_spatial::StereoWidening;
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioInputs, AudioOutput, Io, PrepareError, Processor, RenderConfig,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{Db, Latency, Quantity, SampleRate, Samples, Seconds, StereoWidth, Tail};

/// The number of frames between two looks at the controls, 16.
pub const GRID: usize = 16;

/// The longest pre-delay, half a second.
pub const MAX_PRE_DELAY: Seconds = Seconds::new(0.5);

/// The lowest wet level, which is silence.
pub const WET_MIN: Db = Db::FLOOR;

/// The highest wet level, +24 dB.
pub const WET_MAX: Db = Db::new(24.0);

/// The widest stereo image, twice the reverb's own.
pub const WIDTH_MAX: StereoWidth = StereoWidth::new(2.0).unwrap();

/// The longest pre-delay as the delay line's own type.
const LONGEST: DelayTime = DelayTime::new(MAX_PRE_DELAY).unwrap();

/// The cells of the three controls of the stage; clones share the cells.
#[derive(Clone, Debug)]
pub(crate) struct Cells {
    pub(crate) pre_delay: Param<Seconds>,
    /// The width, read only when the output is stereo.
    pub(crate) width: Param<StereoWidth>,
    pub(crate) stereo: bool,
    pub(crate) wet: Param<Db>,
}

impl Cells {
    /// No pre-delay, the reverb's own width (when the output is stereo) and 0 dB.
    pub(crate) fn new(stereo: bool) -> Self {
        Self {
            pre_delay: Param::new(Seconds::ZERO),
            width: Param::new(StereoWidth::NEUTRAL),
            stereo,
            wet: Param::new(Db::new(0.0)),
        }
    }
}

/// The amplitude of a wet level in decibels; the floor is silence.
pub(crate) fn amplitude(db: f64) -> f64 {
    if db <= Db::FLOOR.get() {
        0.0
    } else {
        Db::new(db).to_amplitude().get()
    }
}

/// Where an aim reads the controls: at a frame of the block, each cell moved by its control input,
/// or (`None`) from the cells alone, which is what they read while every control input is silent.
pub(crate) type Reading<'r, 'a, 'b, F> = Option<(&'r AudioInputs<'a, 'b, F>, usize)>;

/// The value of `control` where `reading` says.
pub(crate) fn read<F: Float, U: ParamValue + Quantity + Send + Sync + 'static>(
    control: &Control<U>,
    reading: Reading<'_, '_, '_, F>,
) -> f64 {
    reading.map_or_else(
        || control.value(),
        |(inputs, frame)| control.value_at(inputs, frame),
    )
}

/// A runner of a reverb node: what the processor asks of the dsp type, so that one processor drives
/// them all.
pub(crate) trait Engine<F: Float>: Send {
    /// Reads the runner's controls where `reading` says and aims it at them.
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>);
    /// Takes the runner to its aim at once.
    fn jump(&mut self);
    /// Whether every control input of the runner is silent in this block.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;
    /// Runs the block.
    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch>;
    /// The ring-out to `Idle::FLOOR`.
    fn tail(&self) -> Tail;
    /// Whether every state the next frame reads is exactly 0, so silent input gives exactly 0 out
    /// forever.
    fn is_at_rest(&self) -> bool;
    /// Moves the runner on by `frames` frames of silent input without running them, from a state
    /// that is cleared (`reset`) or at rest (`is_at_rest`): what a runner keeps besides its signal
    /// (the phase of its modulation, its counts, the ramps of its controls) is where those frames
    /// would leave it.
    fn advance(&mut self, frames: Samples);
    /// Whether the reverb is still moving to the values it was last given.
    fn is_ramping(&self) -> bool;
    /// Clears the state.
    fn reset(&mut self);
}

/// The width of a stereo output: its control, the widening, and the two planes the runner writes
/// for the widening to read.
struct Width<F: Float> {
    control: Control<StereoWidth>,
    widening: StereoWidening<F>,
    reverb: [F; 2 * GRID],
}

impl<F: Float> Width<F> {
    fn new(control: Control<StereoWidth>) -> Self {
        let mut widening = StereoWidening::new(Samples::new(GRID));
        widening.retarget(StereoWidth::clamped(control.value()));
        widening.jump_to_target();
        Self {
            control,
            widening,
            reverb: [F::ZERO; 2 * GRID],
        }
    }

    /// Writes into `cell` what `render` gives, at the width in force; whether `render` and the
    /// widening took it. The width's ramp moves on by the frames of `cell` either way.
    fn run(
        &mut self,
        render: impl FnOnce(&mut PlanesMut<'_, F>) -> bool,
        cell: &mut PlanesMut<'_, F>,
    ) -> bool {
        let frames = cell.frames();
        let used = 2 * frames.get();
        let rendered = PlanesMut::new(&mut self.reverb[..used], ChannelCount::STEREO)
            .is_ok_and(|mut reverb| render(&mut reverb));
        if rendered
            && let Ok(reverb) = Planes::new(&self.reverb[..used], ChannelCount::STEREO)
            && let Ok(mut block) = Block::new(reverb, cell.reborrow())
            && self.widening.process(&mut block).is_ok()
        {
            return true;
        }
        self.widening.advance(frames);
        false
    }
}

/// The pre-delay in front of a runner, and the width and the wet level behind it.
pub(crate) struct Stage<F: Float> {
    pre: Delay<F>,
    pre_delay: Control<Seconds>,
    width: Option<Width<F>>,
    wet: Control<Db>,
    designed: DesignedValues<3>,
    wet_ramp: Ramp<f64>,
    /// The longest the pre-delay's present delay can be, in seconds: the aim, or the last reach
    /// less the slew of the frames since.
    reach: f64,
    /// The pre-delay aimed at, in seconds.
    target: f64,
    rate: SampleRate,
    scratch: Vec<F>,
    channels: ChannelCount,
    out: AudioOutput,
}

impl<F: Float> Stage<F> {
    /// Adds the control inputs of the stage (the pre-delay, the width when there are cells for it,
    /// the wet level) and the output of `out_map` to `ports`.
    ///
    /// Fails if `input` has more channels than a delay can have.
    pub(crate) fn declare(
        ports: &mut Ports,
        cells: &Cells,
        input: ChannelMap,
        out_map: ChannelMap,
        config: &RenderConfig,
    ) -> Result<Self, PrepareError> {
        let pre_delay = Control::declare(
            ports,
            cells.pre_delay.clone(),
            LinearLaw,
            Seconds::ZERO..=MAX_PRE_DELAY,
        );
        let width = cells.stereo.then(|| {
            Control::declare(
                ports,
                cells.width.clone(),
                LinearLaw,
                StereoWidth::MONO..=WIDTH_MAX,
            )
        });
        let wet = Control::declare(ports, cells.wet.clone(), LinearLaw, WET_MIN..=WET_MAX);
        let out = ports.audio_output(out_map);
        let channels = input.channels();
        let rate = config.sample_rate();
        let layout = DelayLayout::new(channels, LONGEST).map_err(PrepareError::failed)?;
        let mut pre = Delay::new(&layout, rate, Samples::new(GRID));
        let (time, gain) = (pre_delay.value(), wet.value());
        let width_now = width.as_ref().map_or(1.0, Control::value);
        let width = width.map(Width::new);
        pre.retarget(&Self::pre_controls(time), None);
        pre.jump_to_target();
        Ok(Self {
            pre,
            designed: DesignedValues::new([time, width_now, gain]),
            wet_ramp: Ramp::new(amplitude(gain)),
            reach: time,
            target: time,
            rate,
            scratch: vec![F::ZERO; channels.count() * GRID],
            channels,
            pre_delay,
            width,
            wet,
            out,
        })
    }

    fn pre_controls(time: f64) -> DelayControls {
        DelayControls {
            time: Seconds::new(time),
            ..DelayControls::DEFAULT
        }
    }

    /// Moves the stage on by `frames` frames of silent input without running them, from a
    /// pre-delay line that is cleared or at rest: the ramps of the pre-delay, the width and the
    /// level, and the reach of the pre-delay, are where those frames would leave them.
    pub(crate) fn advance(&mut self, frames: Samples) {
        self.pre.advance(frames);
        if let Some(width) = &mut self.width {
            width.widening.advance(frames);
        }
        self.wet_ramp.advance(frames);
        self.reach_after(frames.get());
    }

    /// The reach after `frames` more frames of the pre-delay's glide.
    fn reach_after(&mut self, frames: usize) {
        self.reach = (self.reach - DELAY_SLEW * frames as f64 / self.rate.get()).max(self.target);
    }

    /// The output port.
    pub(crate) fn out(&self) -> AudioOutput {
        self.out
    }

    /// Whether every control input of the stage is silent in this block.
    pub(crate) fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.pre_delay.is_silent(inputs)
            && self
                .width
                .as_ref()
                .is_none_or(|w| w.control.is_silent(inputs))
            && self.wet.is_silent(inputs)
    }

    /// Aims the pre-delay, the width and the wet level at the controls where `reading` says.
    pub(crate) fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let time = read(&self.pre_delay, reading);
        let width = self
            .width
            .as_ref()
            .map_or(1.0, |w| read(&w.control, reading));
        let gain = read(&self.wet, reading);
        if self.designed.update([time, width, gain]) {
            self.pre.retarget(&Self::pre_controls(time), None);
            if let Some(w) = &mut self.width {
                w.widening.retarget(StereoWidth::clamped(width));
            }
            self.wet_ramp
                .retarget_in(amplitude(gain), Samples::new(GRID));
            self.target = time;
            self.reach = self.reach.max(self.target);
        }
    }

    /// Takes the pre-delay, the width and the wet level to their aims at once.
    pub(crate) fn jump(&mut self) {
        self.pre.jump_to_target();
        if let Some(width) = &mut self.width {
            width.widening.jump_to_target();
        }
        self.wet_ramp.jump_to_target();
        self.reach = self.target;
    }

    /// Runs the frames `range` of `input` through the pre-delay, `runner` and the width and level
    /// into `output`; a range the runner refuses (it returns `false`) is written as silence.
    pub(crate) fn run(
        &mut self,
        runner: impl FnOnce(&mut Block<'_, F>) -> bool,
        input: &Planes<'_, F>,
        output: &mut PlanesMut<'_, F>,
        range: Range<usize>,
    ) {
        let frames = range.len();
        let gain = self.wet_ramp.block(Samples::new(frames));
        self.reach_after(frames);
        let mut cell = output.slice_mut(range.clone());
        let input = input.slice(range);
        let (pre, delayed, channels) = (&mut self.pre, &mut self.scratch, self.channels);
        let render =
            |out: &mut PlanesMut<'_, F>| Self::render(pre, delayed, channels, runner, input, out);
        let rendered = match &mut self.width {
            Some(width) => width.run(render, &mut cell),
            None => render(&mut cell),
        };
        if !rendered {
            cell.silence();
            return;
        }
        for c in 0..cell.channels().count() {
            for (n, y) in cell.plane_mut(c).iter_mut().enumerate() {
                *y = F::from_design(gain.value_at(n) * Into::<f64>::into(*y));
            }
        }
    }

    /// The pre-delay `pre`, whose output the planes of `scratch` take, and the runner over one
    /// cell; whether both took it.
    fn render(
        pre: &mut Delay<F>,
        scratch: &mut [F],
        channels: ChannelCount,
        runner: impl FnOnce(&mut Block<'_, F>) -> bool,
        input: Planes<'_, F>,
        cell: &mut PlanesMut<'_, F>,
    ) -> bool {
        let used = channels.count() * input.frames().get();
        let Ok(delayed) = PlanesMut::new(&mut scratch[..used], channels) else {
            return false;
        };
        let Ok(mut block) = Block::new(input, delayed) else {
            return false;
        };
        // The pre-delay is driven by its cell and ramps alone: a signal of zeros moves nothing.
        // A range is a grid cell, so it is never longer than the signal.
        let zeros = [F::ZERO; GRID];
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros,
        };
        let signals = DelaySignals {
            time: still,
            feedback: still,
        };
        if pre.process(signals, &mut block).is_err() {
            return false;
        }
        let Ok(delayed) = Planes::new(&scratch[..used], channels) else {
            return false;
        };
        let Ok(mut block) = Block::new(delayed, cell.reborrow()) else {
            return false;
        };
        runner(&mut block)
    }

    /// The ring-out of the pre-delay and `engine`: the longest the pre-delay can be at present, and
    /// two frames for the read between two, added to the runner's.
    pub(crate) fn tail(&self, engine: Tail) -> Tail {
        match engine {
            Tail::Finite(frames) => Tail::Finite(
                frames + Seconds::new(self.reach).to_samples_ceil(self.rate) + Samples::new(2),
            ),
            other => other,
        }
    }

    /// Whether the pre-delay's line is exactly at rest.
    pub(crate) fn is_at_rest(&self) -> bool {
        self.pre.is_at_rest()
    }

    /// Clears the pre-delay's line, unless the pre-delay glides: a reset would end the glide.
    pub(crate) fn reset(&mut self) {
        if !StatefulProcessor::is_ramping(&self.pre) {
            self.pre.reset();
        }
    }
}

/// The processor of a reverb node: the stage around a runner, the idle rule and the grid.
pub(crate) struct Reverb<F: Float, E: Engine<F>> {
    parts: (E, Stage<F>),
    idle: Idle,
    signal: AudioInput,
}

impl<F: Float, E: Engine<F>> Reverb<F, E> {
    pub(crate) fn new(engine: E, stage: Stage<F>, latency: Latency, signal: AudioInput) -> Self {
        Self {
            parts: (engine, stage),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
        }
    }
}

impl<F: Float, E: Engine<F> + 'static> Processor<F> for Reverb<F, E> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past graph frame 0. Asked before `start_block`, which counts the call.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self.idle.start_block(first, frames);
        let (engine, stage) = &mut self.parts;
        if adding {
            // The frames before the node was there ran on silent control inputs, at the cells'
            // values: the runner and the stage are taken there before they move on over them, so
            // the phase of a modulation is that of a node there from frame 0.
            engine.aim(None);
            stage.aim(None);
            engine.jump();
            stage.jump();
        }
        // The runner was cleared in the call that reported, or was at rest, and has not run since.
        // It and the stage move on over the frames skipped on the controls they had, before a cell
        // is read: a write that woke the node then starts its ramp where a node called all along
        // starts it.
        engine.advance(skipped);
        stage.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && engine.is_silent(&inputs)
                && stage.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(stage.out());
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    engine.aim(Some((&inputs, start)));
                    stage.aim(Some((&inputs, start)));
                }
                stage.run(
                    |block| engine.run(block).is_ok(),
                    &input,
                    &mut output,
                    cell.range,
                );
            }
        }
        // A reverb that never fades (a frozen one) keeps its sound: the silence it is given does not
        // count towards a tail it may have once it thaws, and it is never at rest while it keeps
        // any. A tail the dsp cannot prove (`Unknown`) still reports by the runners' exact rest.
        let mut fades = true;
        if quiet {
            let tail = stage.tail(engine.tail());
            self.idle.set_tail(tail);
            fades = tail != Tail::Unbounded;
        }
        if self.idle.rest_runner(
            quiet && fades,
            frames,
            &mut self.parts,
            |(engine, stage)| engine.is_at_rest() && stage.is_at_rest(),
            // A reset would end a glide.
            |(engine, stage)| {
                if !engine.is_ramping() {
                    engine.reset();
                }
                stage.reset();
            },
        ) {
            io.report_idle();
        }
    }
}
