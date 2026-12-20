//! The feedback delay node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{Delay, DelayControls, DelayLayout, DelaySignals, DelaySync, DelayTime};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Offset, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Db, Feedback, Samples, Seconds, Tail};

/// The frames between two reads of the controls: the length of the dsp's feedback ramps and
/// the step of the control grid.
pub const GRID: usize = 16;

/// How much deeper in decibels the idle floor is than the floor of the dsp delay's tail.
///
/// The dsp states the ring-out of a loop to 60 dB down. A loop falls by the same number of
/// decibels each trip, so a ring-out to `Idle::FLOOR` (120 dB down) takes twice the trips.
const IDLE_FLOOR_OVER_DSP_FLOOR: usize = 2;

/// The floor the tail is asked at, 60 dB down.
const DSP_FLOOR: Db = Db::new(-60.0);

/// The cells an app writes to move a [`FeedbackDelay`]; clones share the cells.
///
/// The time is clamped to `0..=max_delay` (the longest delay the node was built with) and the
/// feedback to `0..=0.99`, where the delay reads them, after the control input has moved them; a
/// cell keeps what was written.
#[derive(Clone, Debug)]
pub struct FeedbackDelayControls {
    /// The delay in seconds. A control input adds seconds.
    pub time: Param<Seconds>,
    /// How much of the delayed signal recirculates into the line. A control input adds to it.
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
/// The delay is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame. The feedback reaches it in [`GRID`] frames. The time moves at no more
/// than the dsp's `DELAY_SLEW` (an eighth of a frame of delay per frame), because a delay that
/// moves bends the pitch of what it reads: a time written to a cell glides to its value and
/// does not jump, and a control input moves the time at that pace. The design is made again only
/// when a value it is made from moved.
///
/// # Latency, tail and idle
///
/// The latency is none: the echo is the effect and not processing delay. With the signal and both
/// control inputs silent for the delay's tail to 120 dB down the node reports idle and clears the
/// lines in that call, so that the calls the renderer then skips and calls that would have
/// delayed silence give the same bits. The tail is twice the dsp delay's (`Delay::tail`, which is
/// to 60 dB down) and follows the controls. The first call after a skip takes the time and the
/// feedback to their aims at once.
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

/// The tail the dsp states, which is to 60 dB down, stretched to the idle floor.
fn to_idle_floor(tail: Tail) -> Tail {
    match tail {
        Tail::Finite(frames) => Tail::Finite(Samples::new(
            frames.get().saturating_mul(IDLE_FLOOR_OVER_DSP_FLOOR),
        )),
        other => other,
    }
}

impl<F: Float> Node<F> for FeedbackDelay<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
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
        let aimed = [time.value(), feedback.value()];
        let layout = DelayLayout::new(self.map.channels(), self.max_delay);
        let mut delay = Delay::new(&layout, config.sample_rate(), Samples::new(GRID));
        delay.retarget(&aim(aimed), None);
        delay.jump_to_target();
        ports.set_latency(delay.latency());
        let processor = FeedbackDelayProcessor {
            delay,
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            time,
            feedback,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct FeedbackDelayProcessor<F: Float> {
    delay: Delay<F>,
    aimed: Aimed<2>,
    idle: Idle,
    signal: AudioInput,
    time: Control<Seconds>,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for FeedbackDelayProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.time.is_silent(&inputs)
                && self.feedback.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let first_after_skip = resumed && start == 0;
                if cell.on_grid || first_after_skip {
                    let values = [
                        self.time.at(&inputs, start),
                        self.feedback.at(&inputs, start),
                    ];
                    if self.aimed.moved(values) {
                        self.delay.retarget(&aim(values), None);
                    }
                    if first_after_skip {
                        self.delay.jump_to_target();
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    let signals = DelaySignals {
                        time: None,
                        feedback: None,
                    };
                    self.delay.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle
                .set_tail(to_idle_floor(self.delay.tail(DSP_FLOOR)));
        }
        if self.idle.rest(quiet, frames, || self.delay.reset()) {
            io.report_idle();
        }
    }
}
