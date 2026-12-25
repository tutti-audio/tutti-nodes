//! The feedback delay node.

use arc_lend::Publisher;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{
    Delay, DelayControls, DelayLayout, DelayLayoutError, DelaySignals, DelaySync, DelayTime,
    NoteTimes,
};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{
    Control, ControlInputs, DesignedValues, Grid, Ports, SyncedTransport, run_range,
};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Bpm, Feedback, Frame, Losses, Samples, Seconds, Tail};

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

/// The cells an app writes to move a [`FeedbackDelay`] made [`synced`](FeedbackDelay::synced);
/// clones share the cells. Its time is its note at the transport's tempo and has no cell.
#[derive(Clone, Debug)]
pub struct SyncedFeedbackDelayControls {
    /// As [`FeedbackDelayControls::feedback`].
    pub feedback: Param<Feedback>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

/// A feedback delay over tutti-dsp-delay-line, of a width and a longest delay chosen when it is
/// built.
///
/// Each channel is its own line: channel `c` of the input feeds channel `c` of the output, and no
/// channel feeds another. The output is the delayed signal alone, the wet signal: the blend with
/// the dry input is the graph's mix. The time is either seconds in a cell ([`new`](Self::new)) or a
/// note value at the tempo of a published transport ([`synced`](Self::synced)).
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
/// A control input left unwired reads silence, which moves nothing. A synced delay has no time
/// control input: its ports are the signal, the feedback control input and the delayed signal.
///
/// # Tempo sync
///
/// A delay made [`synced`](Self::synced) is as long as its note ([`NoteTimes`], one for every
/// channel or one each) at the tempo of the transport at the frame it comes out at
/// ([`Io::output_frame`]): the dsp's `DelaySync::Synced`. A note longer than `max_delay` reads the
/// longest delay. The tempo is read at the points of the control grid, playing or stopped, and a
/// new one moves the time as a written time does: it glides at `DELAY_SLEW`, so a tempo change
/// bends the pitch of what is read and does not click. A node's first call takes the tempo at
/// once.
///
/// The tail of a synced delay is that of the longest delay its line holds (`Delay::tail`), so a
/// `max_delay` near the notes used reports idle sooner. A publication wakes a skipped node. A tempo map
/// that changes along the song moves the time with no publication, so under such a map a synced
/// delay is never skipped while the transport plays (`Processor::wakes` answers `true`).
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
/// With both control inputs silent a delay timed in seconds reads its cells once a block, at its
/// first such frame, so a write made while a block renders is heard from the next one on.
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
/// nothing, whichever comes first. The read is linear, so the figure is finite at every setting.
/// After the feedback is lowered the figure stays that of the higher one until the lines are
/// silent, since what they carry was fed round at it.
/// While a control input is not zero it is the ceiling, that of the longest line at a feedback of
/// 0.99, and once the inputs are zero again the passes are counted at the greatest feedback they
/// reached until the lines are at rest. The calls the renderer then skips and calls that would
/// have delayed silence give the same bits. A write to a cell wakes a skipped node (`Processor::wakes`), which
/// moves the ramps on by the frames skipped (`Delay::advance`) before it reads the cell, so from
/// that call on it plays as a node called all along does: a written time glides and a written
/// feedback ramps. A node first called past frame 0 of the graph's outputs takes its cells at once.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)), and one published later is counted in
/// [`transport_losses`](SyncedFeedbackDelayControls::transport_losses) and not followed. While it is, a synced delay keeps the
/// tempo it last read, so the echoes go on at their time: a change of time would bend the pitch of what they carry.
///
/// Each change queued on the transport ([`Transport::next_change`]) is followed on its frame. One published after the
/// node rendered that frame is followed from the next one, a beat between them not given, and is counted in
/// [`transport_losses`](SyncedFeedbackDelayControls::transport_losses) as lost. So an app gives [`Machine::command`](tutti_timeline::Machine::command) the
/// first frame no node has rendered: the frames rendered, and the graph's output latency after them.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_delay_line::DelayTime;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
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
/// let (declaration, _processor) = prepare_alone(&mut delay, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct FeedbackDelay<F> {
    map: ChannelMap,
    max_delay: DelayTime,
    time: Time,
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
            time: Time::Seconds(controls.time.clone()),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// A feedback delay over `map` that holds up to `max_delay`, as long as `notes` at the tempo of
    /// `transport`, at `feedback`, and the cell that moves the feedback.
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_delay_line::{DelayTime, NoteTimes};
    /// use tutti_graph_node::testing::prepare_alone;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{FeedbackDelay, Publisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_music::NoteDuration;
    /// use tutti_units::{Bpm, Feedback, SampleRate, Samples, Seconds};
    ///
    /// let transport = Publisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let (mut delay, controls) = FeedbackDelay::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     DelayTime::new(Seconds::new(2.0)).unwrap(),
    ///     &transport,
    ///     NoteTimes::linked(NoteDuration::QUARTER),
    ///     Feedback::new(0.5).unwrap(),
    /// )?;
    /// controls.feedback.store(Feedback::new(0.7).unwrap());
    /// let (declaration, _processor) = prepare_alone(&mut delay, &RenderConfig::default())?;
    /// assert_eq!(declaration.audio_inputs().len(), 2);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`DelayLayoutError`] when `notes` holds a note for each channel and their number is not the
    /// width of `map`.
    pub fn synced(
        map: ChannelMap,
        max_delay: DelayTime,
        transport: &Publisher<Transport>,
        notes: NoteTimes,
        feedback: Feedback,
    ) -> Result<(Self, SyncedFeedbackDelayControls), DelayLayoutError> {
        DelayLayout::new(map.channels(), max_delay).with_notes(notes)?;
        let controls = SyncedFeedbackDelayControls {
            feedback: Param::new(feedback),
            transport_losses: SharedCounter::new(),
        };
        let node = Self {
            map,
            max_delay,
            time: Time::Notes(
                Box::new(notes),
                transport.clone(),
                controls.transport_losses.clone(),
            ),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

/// What the time of a node is given by.
#[derive(Debug)]
enum Time {
    Seconds(Param<Seconds>),
    /// The notes are boxed: they hold one for every channel there can be.
    Notes(Box<NoteTimes>, Publisher<Transport>, SharedCounter<Losses>),
}

/// What the time of a processor is read from.
enum TimeRead {
    Seconds(Control<Seconds>),
    Tempo(SyncedTransport),
}

/// [`TimeRead`] for the length of one call.
#[derive(Clone, Copy)]
enum TimeNow<'a> {
    Seconds(&'a Control<Seconds>),
    Tempo(&'a Transport),
    /// The tempo last read, while the transport is at another rate than the graph's.
    Kept(f64),
}

impl TimeNow<'_> {
    /// The seconds in the cell, or the beats a minute at `frame`.
    fn value(self, frame: Frame) -> f64 {
        match self {
            Self::Seconds(time) => time.value(),
            Self::Tempo(transport) => transport.at(frame).position_at(frame).tempo.get(),
            Self::Kept(tempo) => tempo,
        }
    }

    /// Whether the value can move from `frame` on with no write and no change of the transport.
    fn moves_by_itself(self, frame: Frame) -> bool {
        match self {
            Self::Seconds(_) | Self::Kept(_) => false,
            Self::Tempo(transport) => {
                let transport = transport.at(frame);
                matches!(transport.playback(), Playback::Playing { .. })
                    && transport.tempo_map().constant_tempo().is_none()
            }
        }
    }
}

/// What the delay's ramps go to at `frame`, without the control inputs: [`TimeNow::value`] and the
/// feedback inside its range.
fn cells(time: TimeNow<'_>, feedback: &Control<Feedback>, frame: Frame) -> [f64; 2] {
    [time.value(frame), feedback.value()]
}

/// Aims `delay` at the values of [`cells`]. The dsp delay clamps the time into its line.
fn aim<F: Float>(delay: &mut Delay<F>, time: TimeNow<'_>, values: [f64; 2]) {
    let (sync, seconds, tempo) = match time {
        TimeNow::Seconds(_) => (DelaySync::Free, Seconds::new(values[0]), None),
        TimeNow::Tempo(_) | TimeNow::Kept(_) => {
            (DelaySync::Synced, Seconds::ZERO, Bpm::new(values[0]))
        }
    };
    let controls = DelayControls {
        sync,
        time: seconds,
        feedback: Feedback::clamped(values[1]),
        cross_feedback: Feedback::NEUTRAL,
    };
    delay.retarget(&controls, tempo);
}

impl<F: Float> Node<F> for FeedbackDelay<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let mut layout = DelayLayout::new(self.map.channels(), self.max_delay);
        let mut time = match &self.time {
            Time::Seconds(cell) => TimeRead::Seconds(Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
                Seconds::ZERO..=self.max_delay.get(),
            )),
            Time::Notes(notes, transport, transport_losses) => {
                layout = layout.with_notes(**notes).map_err(PrepareError::failed)?;
                TimeRead::Tempo(
                    SyncedTransport::new(transport, transport_losses.clone(), cx)
                        .map_err(PrepareError::failed)?,
                )
            }
        };
        let feedback = Control::declare(
            &mut ports,
            self.feedback.clone(),
            Offset::Linear,
            Feedback::NEUTRAL..=Feedback::MAX_STABLE,
        );
        let out = ports.audio_output(self.map);
        let mut delay = Delay::new(&layout, cx.config().sample_rate(), Samples::new(GRID));
        let mut start = |time: TimeNow<'_>| {
            let values = cells(time, &feedback, Frame::ZERO);
            aim(&mut delay, time, values);
            values
        };
        let designed = match &mut time {
            TimeRead::Seconds(control) => start(TimeNow::Seconds(control)),
            TimeRead::Tempo(published) => published.read(Frame::ZERO..Frame::ZERO, |transport| {
                // `new` has refused a transport at another rate, so one here was published while
                // this node was being prepared: it is not followed, and the line starts at 120.
                start(transport.map_or(TimeNow::Kept(120.0), TimeNow::Tempo))
            }),
        };
        delay.jump_to_target();
        ports.set_latency(delay.latency());
        let processor = FeedbackDelayProcessor {
            time,
            core: Core {
                delay,
                designed: DesignedValues::new(designed),
                idle: Idle::new(Tail::Unknown),
                stale: false,
                tempo: designed[0],
                signal,
                feedback,
                out,
            },
        };
        Ok(ports.finish(processor))
    }
}

struct FeedbackDelayProcessor<F: Float> {
    time: TimeRead,
    core: Core<F>,
}

/// What a processor holds beside what its time is read from.
struct Core<F: Float> {
    delay: Delay<F>,
    designed: DesignedValues<2>,
    idle: Idle,
    /// Whether a synced delay is to be called again though nothing was published since.
    stale: bool,
    /// The tempo of a synced delay as last read from a transport.
    tempo: f64,
    signal: AudioInput,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for FeedbackDelayProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        match &mut self.time {
            TimeRead::Seconds(time) => self.core.process(io, TimeNow::Seconds(time)),
            TimeRead::Tempo(published) => {
                let first = io.output_frame();
                published.read(first..first + io.block_frames(), |transport| {
                    let kept = TimeNow::Kept(self.core.tempo);
                    self.core
                        .process(io, transport.map_or(kept, TimeNow::Tempo));
                });
            }
        }
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        match &mut self.time {
            TimeRead::Seconds(_) => false,
            TimeRead::Tempo(published) => published.wakes(first, frames) || self.core.stale,
        }
    }
}

impl<F: Float> Core<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>, time: TimeNow<'_>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on
        // them. A synced one does at any first frame, since the transport may have been published
        // again since `prepare`.
        let adding = self.idle.is_first_call()
            && (first.get() > 0 || matches!(time, TimeNow::Tempo(_) | TimeNow::Kept(_)));
        if adding {
            let values = cells(time, &self.feedback, first);
            if !matches!(time, TimeNow::Seconds(_)) {
                self.tempo = values[0];
            }
            if self.designed.update(values) {
                aim(&mut self.delay, time, values);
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
                && match time {
                    TimeNow::Seconds(control) => control.is_silent(&inputs),
                    TimeNow::Tempo(_) | TimeNow::Kept(_) => true,
                }
                && self.feedback.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            // The time signal of a synced delay, which has no time control input.
            let still = [F::ZERO; GRID];
            // A time that follows the song moves by itself, so it is read at every point.
            let controls = match time {
                TimeNow::Seconds(control)
                    if control.is_silent(&inputs) && self.feedback.is_silent(&inputs) =>
                {
                    ControlInputs::Silent
                }
                TimeNow::Seconds(_) | TimeNow::Tempo(_) | TimeNow::Kept(_) => ControlInputs::Driven,
            };
            for cell in Grid::new(GRID).reads(first, frames, controls) {
                if cell.on_grid {
                    let at = Frame::new(first.get() + cell.range.start as u64);
                    let values = cells(time, &self.feedback, at);
                    if !matches!(time, TimeNow::Seconds(_)) {
                        self.tempo = values[0];
                    }
                    if self.designed.update(values) {
                        aim(&mut self.delay, time, values);
                    }
                }
                let signals = DelaySignals {
                    time: match time {
                        TimeNow::Seconds(control) => {
                            control.modulation(&inputs, cell.range.clone())
                        }
                        TimeNow::Tempo(_) | TimeNow::Kept(_) => Modulation {
                            law: Offset::Linear,
                            frames: &still[..cell.range.len()],
                        },
                    },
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
        if let TimeNow::Tempo(_) = time {
            // A block with no point of the grid leaves the aim at the tempo of an earlier
            // publication, which skipped frames would run at, and a tempo that moves along the
            // song moves the time with no publication: either way the node is to be called again.
            let last = first + Samples::new(frames.get() - 1);
            let now = cells(time, &self.feedback, last);
            self.stale = time.moves_by_itself(last) || self.designed != DesignedValues::new(now);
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
