//! The feedback delay node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{Delay, DelayControls, DelayLayout, DelaySignals, DelaySync, DelayTime};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Feedback, Samples, Seconds, Tail};

/// The frames between two reads of the controls: the length of the dsp's feedback ramps and
/// the step of the control grid.
pub const GRID: usize = 16;

/// The cells an app writes to move a [`FeedbackDelay`]; clones share the cells.
///
/// The time is clamped to `0..=max_delay` (the longest delay the node was built with) and the
/// feedback to `0..=0.99` where the delay reads them; a cell keeps what was written. What a control
/// input adds is clamped by the delay: the time into the line and the feedback into `0..=0.99`.
#[derive(Clone, Debug)]
pub struct FeedbackDelayControls {
    /// The delay in seconds. A control input adds seconds, frame by frame.
    pub time: Param<Seconds>,
    /// How much of the delayed signal recirculates into the line. A control input adds to it, frame
    /// by frame.
    pub feedback: Param<Feedback>,
}

/// A feedback delay over tutti-dsp-delay-line, of a width and a longest delay chosen when it is
/// built.
///
/// Each channel is its own line: channel `c` of the input feeds channel `c` of the output, and no
/// channel feeds another. The output is the delayed signal alone, the wet signal: the blend with
/// the dry input is the graph's mix. A time that follows a tempo is not offered, because a node
/// has no transport to read yet; the time is in seconds.
///
/// An impulse that enters at frame `n` leaves at frame `n + d` with the time `d` in frames, and
/// its echo `k` (counting the first as 0) leaves at `n + (k + 1) d` with amplitude `feedback^k`.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the time control input, mono, an offset in seconds;
/// 3. audio input 2: the feedback control input, mono, an offset added to the feedback;
/// 4. audio output 0: the delayed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The line is built in `prepare` for the longest delay the time control allows, which is the
/// `max_delay` given to [`new`](Self::new): the time ranges over `0..=max_delay` (above 0 and at
/// most 10 s, [`DelayTime`]), and a line of that many frames per channel is allocated at the sample
/// rate prepared for. The feedback ranges over `0..=0.99`.
///
/// The delay is aimed at the two cells at every frame that is a multiple of [`GRID`] (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut),
/// and the design is made again only when a cell moved. The feedback reaches the cell's value in
/// [`GRID`] frames. The time moves there at no more than the dsp's `DELAY_SLEW` (an eighth of a
/// frame of delay per frame), because a delay that moves bends the pitch of what it reads: a time
/// written to a cell glides to its value and does not jump.
///
/// A control input is read at every frame and added to the value the cell has ramped to at that
/// frame ([`Control::modulation`](tutti_nodes_control::Control::modulation), the dsp's
/// `DelaySignals`): it is never ramped, so a source at audio rate moves the read at audio rate and
/// a jump in the input is a jump of the delay. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none: the echo is the effect and not processing delay. With the signal and both
/// control inputs silent the node reports idle when the delay's tail to 120 dB down has run
/// (`Delay::tail` at `Idle::FLOOR`, which follows the controls), clearing the lines in that call,
/// or when the dsp's exact check says every line is at rest (`Delay::is_at_rest`), clearing
/// nothing, whichever comes first. A tail the dsp cannot prove is `Tail::Unknown` and only the
/// exact check reports. The tail is that of the cells: what a control input added while the signal
/// sounded is not part of it. The calls the renderer then skips and calls that would have delayed
/// silence give the same bits. A write to a cell wakes a skipped node (`Processor::wakes`), which
/// moves the ramps on by the frames skipped (`Delay::advance`) before it reads the cell, so from
/// that call on it plays as a node called all along does: a written time glides and a written
/// feedback ramps. A node first called past frame 0 of the graph's outputs takes its cells at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_delay_line::DelayTime;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_delay::FeedbackDelay;
/// use tutti_units::{Feedback, Seconds};
///
/// let (mut delay, controls) = FeedbackDelay::<f32>::new(
///     ChannelMap::STEREO,
///     DelayTime::new(Seconds::new(2.0)).unwrap(),
///     Seconds::new(0.25),
///     Feedback::new(0.5).unwrap(),
/// );
/// controls.time.store(Seconds::new(0.5));
/// let (declaration, _processor) = delay.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct FeedbackDelay<F> {
    map: ChannelMap,
    max_delay: DelayTime,
    time: Param<Seconds>,
    feedback: Param<Feedback>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> FeedbackDelay<F> {
    /// A feedback delay over `map` that holds up to `max_delay`, at `time` and `feedback`, and the
    /// cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        max_delay: DelayTime,
        time: Seconds,
        feedback: Feedback,
    ) -> (Self, FeedbackDelayControls) {
        let controls = FeedbackDelayControls {
            time: Param::new(time),
            feedback: Param::new(feedback),
        };
        let node = Self {
            map,
            max_delay,
            time: controls.time.clone(),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The two cells inside their ranges: what the delay's ramps go to, without the control inputs.
fn cells(time: &Control<Seconds>, feedback: &Control<Feedback>) -> [f64; 2] {
    [time.value(), feedback.value()]
}

/// The dsp controls for the time in seconds and the feedback, in that order. The dsp delay clamps
/// the time into its line.
fn aim(values: [f64; 2]) -> DelayControls {
    DelayControls {
        sync: DelaySync::Free,
        time: Seconds::new(values[0]),
        feedback: Feedback::clamped(values[1]),
        cross_feedback: Feedback::NEUTRAL,
    }
}

impl<F: Float> Node<F> for FeedbackDelay<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let time = Control::declare(
            &mut ports,
            self.time.clone(),
            Offset::Linear,
            Seconds::ZERO..=self.max_delay.get(),
        );
        let feedback = Control::declare(
            &mut ports,
            self.feedback.clone(),
            Offset::Linear,
            Feedback::NEUTRAL..=Feedback::MAX_STABLE,
        );
        let out = ports.audio_output(self.map);
        let designed = cells(&time, &feedback);
        let layout = DelayLayout::new(self.map.channels(), self.max_delay);
        let mut delay = Delay::new(&layout, config.sample_rate(), Samples::new(GRID));
        delay.retarget(&aim(designed), None);
        delay.jump_to_target();
        ports.set_latency(delay.latency());
        let processor = FeedbackDelayProcessor {
            delay,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            time,
            feedback,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct FeedbackDelayProcessor<F: Float> {
    delay: Delay<F>,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    time: Control<Seconds>,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for FeedbackDelayProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = cells(&self.time, &self.feedback);
            if self.designed.update(values) {
                self.delay.retarget(&aim(values), None);
            }
            self.delay.jump_to_target();
        }
        // The ramps run through the skipped frames before any cell is read, so a woken node runs
        // them to the values it had.
        self.delay.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.time.is_silent(&inputs)
                && self.feedback.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let values = cells(&self.time, &self.feedback);
                    if self.designed.update(values) {
                        self.delay.retarget(&aim(values), None);
                    }
                }
                let signals = DelaySignals {
                    time: self.time.modulation(&inputs, cell.range.clone()),
                    feedback: self.feedback.modulation(&inputs, cell.range.clone()),
                };
                run_range(&input, &mut output, cell.range, |block| {
                    self.delay.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.delay.tail(Idle::FLOOR));
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.delay,
            Delay::is_at_rest,
            Delay::reset,
        ) {
            io.report_idle();
        }
    }
}
