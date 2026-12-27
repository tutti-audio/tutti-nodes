//! The feedback delay node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, MAX_CHANNELS};
use tutti_dsp_delay_line::{
    Delay, DelayControls, DelayLayout, DelayLayoutError, DelaySignals, DelaySync, DelayTime,
    NoteTimes,
};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{
    Control, ControlInputs, DesignedValues, Grid, Ports, SyncedTransport, TransportReadings,
    TransportSource, run_range,
};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Bpm, Feedback, Frame, Losses, Samples, Seconds, Tail};

/// The number of frames between two looks at the controls, 16.
pub const GRID: usize = 16;

/// The knobs of a [`FeedbackDelay`]: the delay time and the feedback.
///
/// Clones are the same knobs, so any thread can have them. A knob keeps what you wrote. The node
/// limits it to its range when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct FeedbackDelayControls {
    /// The delay time in seconds, from 0 to the node's `max_delay`.
    ///
    /// The control input adds seconds.
    pub time: Param<Seconds>,
    /// How much of each echo goes round again, from 0 (one echo) to 0.99 (a very slow fade).
    ///
    /// The control input adds to it.
    pub feedback: Param<Feedback>,
}

/// The knobs of a [`FeedbackDelay`] made with [`synced`](FeedbackDelay::synced).
///
/// There is no time knob: the time is the note given to the node, at the transport's tempo. Clones
/// are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct SyncedFeedbackDelayControls {
    /// How much of each echo goes round again, as [`FeedbackDelayControls::feedback`].
    pub feedback: Param<Feedback>,
    /// What the node reports about its transport.
    #[controls(skip)]
    pub readings: TransportReadings,
}

/// An echo: plays its input again after a delay, and again, a little quieter each time.
///
/// The *delay time* sets how far apart the echoes are. The *feedback* sets how much of each echo
/// goes round again. Each channel has a delay of its own, and none feeds another. The output holds
/// only the echoes.
///
/// The time is a number of seconds ([`new`](Self::new)) or a note at a song's tempo
/// ([`synced`](Self::synced)).
///
/// # Examples
///
/// One click in, and its echoes 240 frames (5 ms) apart, each half as loud. The node runs alone
/// here, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_delay_line::DelayTime;
/// use tutti_nodes_delay::FeedbackDelay;
/// use tutti_units::{Feedback, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut echo, _knobs) = FeedbackDelay::<f32>::new(
///     ChannelMap::MONO,
///     DelayTime::new(Seconds::new(1.0)).unwrap(),
///     Seconds::new(0.005),
///     Feedback::new(0.5).unwrap(),
/// )?;
///
/// let mut rig = NodeRig::prepare(&mut echo, RenderConfig::default())?;
/// let [signal, _time, _feedback] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0; // the click
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let heard = rig.audio_output(out).plane(0);
/// assert_eq!(heard[0], 0.0); // the click itself is not in the output
/// assert!((heard[240] - 1.0).abs() < 1e-3);
/// assert!((heard[480] - 0.5).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#in-time-with-a-song) has one in a graph, in time with a song.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to the constructor |
/// | audio input 1 | the time control input, mono: seconds to add (not on a synced delay) |
/// | audio input 2 | the feedback control input, mono: what to add to the feedback |
/// | audio output 0 | the echoes, with the signal's channels |
///
/// A synced delay has three ports: the signal, the feedback input and the echoes.
///
/// # How long the delay can be
///
/// `max_delay` is chosen when the node is built, up to 10 seconds. The node allocates that much
/// memory for each channel when the graph prepares it.
///
/// # Changing the time
///
/// A new time is reached by a glide, at most an eighth of a frame of delay for each frame. So the
/// pitch of the echoes bends while it moves, and nothing clicks. A new feedback arrives in 16
/// frames.
///
/// A value on the time control input is not glided: a fast signal there moves the delay as fast.
///
/// # Following a tempo
///
/// A synced delay reads the tempo at the frame its output is heard, whether the transport plays or
/// is stopped. A new tempo glides the time. A note longer than `max_delay` gives `max_delay`.
///
/// While the transport's rate is wrong (see [Following a transport](crate#following-a-transport))
/// the delay keeps the last tempo it read.
///
/// A synced delay is woken by each published transport. Under a tempo map that changes along the
/// song it is never skipped while the transport plays.
///
/// # Latency, tail and idle
///
/// The node has no latency: the echo is the effect. It rests once the input is silent and the
/// echoes are 120 dB down, or once nothing at all is left in it.
///
/// The tail grows with the time and the feedback. After the feedback is turned down it stays the
/// longer one until the echoes are gone. While a control input is not zero it is counted as the
/// longest there can be.
///
/// A synced delay counts its tail from `max_delay`, so a `max_delay` close to the notes you use
/// lets it rest sooner.
#[derive(Debug)]
pub struct FeedbackDelay<F> {
    map: ChannelMap,
    max_delay: DelayTime,
    time: Time,
    feedback: Param<Feedback>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> FeedbackDelay<F> {
    /// Creates a delay of `time`, which can be moved up to `max_delay`, and its knobs.
    ///
    /// Every channel of `map` gets a delay line of its own.
    ///
    /// # Errors
    ///
    /// Returns [`FeedbackDelayError::Width`] if `map` has more than
    /// [`MAX_CHANNELS`] channels.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_delay_line::DelayTime;
    /// use tutti_nodes_delay::FeedbackDelay;
    /// use tutti_units::{Feedback, Seconds};
    ///
    /// let (_node, knobs) = FeedbackDelay::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     DelayTime::new(Seconds::new(2.0)).unwrap(),
    ///     Seconds::new(0.25),
    ///     Feedback::new(0.5).unwrap(),
    /// )?;
    /// knobs.time.store(Seconds::new(0.5)); // half a second between echoes
    /// assert_eq!(knobs.time.load(), Seconds::new(0.5));
    /// # Ok::<(), tutti_nodes_delay::FeedbackDelayError>(())
    /// ```
    pub fn new(
        map: ChannelMap,
        max_delay: DelayTime,
        time: Seconds,
        feedback: Feedback,
    ) -> Result<(Self, FeedbackDelayControls), FeedbackDelayError> {
        check_width(map)?;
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
        Ok((node, controls))
    }

    /// Creates a delay as long as `notes` at the tempo of `transport`, and its knobs.
    ///
    /// `notes` is one note for every channel, or one for each. See
    /// [In time with a song](crate#in-time-with-a-song) for one that plays.
    ///
    /// # Errors
    ///
    /// Returns [`FeedbackDelayError::Width`] as [`new`](Self::new) does, and
    /// [`FeedbackDelayError::Layout`] if `notes` holds a note for each channel and their number is
    /// not the number of channels of `map`.
    ///
    /// # Examples
    ///
    /// A stereo delay whose left echoes are a quarter note apart and whose right ones an eighth:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_delay_line::{DelayTime, NoteTimes};
    /// use tutti_music::{NoteDuration, NoteValue};
    /// use tutti_nodes_delay::tutti_timeline::Transport;
    /// use tutti_nodes_delay::{FeedbackDelay, TransportPublisher};
    /// use tutti_tempo::TempoMap;
    /// use tutti_units::{Bpm, Feedback, SampleRate, Samples, Seconds};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let eighth = NoteDuration::new(NoteValue::EIGHTH);
    /// let notes = NoteTimes::try_from([NoteDuration::QUARTER, eighth].as_slice())?;
    /// let longest = DelayTime::new(Seconds::new(2.0)).unwrap();
    /// let feedback = Feedback::new(0.5).unwrap();
    ///
    /// let stereo = FeedbackDelay::<f32>::synced(
    ///     ChannelMap::STEREO,
    ///     longest,
    ///     &transport,
    ///     notes,
    ///     feedback,
    /// );
    /// assert!(stereo.is_ok());
    ///
    /// // Two notes do not fit one channel.
    /// let mono = FeedbackDelay::<f32>::synced(
    ///     ChannelMap::MONO,
    ///     longest,
    ///     &transport,
    ///     notes,
    ///     feedback,
    /// );
    /// assert!(mono.is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn synced(
        map: ChannelMap,
        max_delay: DelayTime,
        transport: impl Into<TransportSource>,
        notes: NoteTimes,
        feedback: Feedback,
    ) -> Result<(Self, SyncedFeedbackDelayControls), FeedbackDelayError> {
        check_width(map)?;
        DelayLayout::new(map.channels(), max_delay)?.with_notes(notes)?;
        let (transport_losses, readings) = TransportReadings::new();
        let controls = SyncedFeedbackDelayControls {
            feedback: Param::new(feedback),
            readings,
        };
        let node = Self {
            map,
            max_delay,
            time: Time::Notes(Box::new(notes), transport.into(), transport_losses),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

/// Why a [`FeedbackDelay`] could not be made.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum FeedbackDelayError {
    /// The delay would have more than [`MAX_CHANNELS`] channels.
    #[error("a feedback delay has at most {MAX_CHANNELS} channels, not {channels:?}")]
    Width {
        /// The channels of the map given.
        channels: ChannelCount,
    },
    /// The notes do not fit the delay.
    #[error(transparent)]
    Layout(#[from] DelayLayoutError),
}

/// Refuses a map the delay has no room for.
fn check_width(map: ChannelMap) -> Result<(), FeedbackDelayError> {
    let channels = map.channels();
    if channels.count() > MAX_CHANNELS {
        return Err(FeedbackDelayError::Width { channels });
    }
    Ok(())
}

/// What the time of a node is given by.
#[derive(Debug)]
enum Time {
    Seconds(Param<Seconds>),
    /// The notes are boxed: they hold one for every channel there can be.
    Notes(Box<NoteTimes>, TransportSource, SharedCounterWriter<Losses>),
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
        let mut layout =
            DelayLayout::new(self.map.channels(), self.max_delay).map_err(PrepareError::failed)?;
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
