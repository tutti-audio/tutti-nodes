//! Reading what your program publishes, and where a node is in a song.

use crate::transport_source::{TransportOrigin, TransportSource};
use arc_lend::{Publisher, Reader};
use core::ops::Range;
use tutti_graph_node::{PrepareContext, RunningWriter};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_rt_seqlock::{Attempt, Generation, SeqLockReader};
use tutti_timeline::{GridPosition, HostSnapshot, HostTransport, Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// What your program can read back from a node that follows a transport. Clones share the counts.
#[derive(Clone, Debug)]
pub struct TransportReadings {
    /// What the node did not follow since it was built.
    ///
    /// A change that arrived too late is counted as *lost*, and a transport at the wrong sample
    /// rate as *refused*. See [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

impl TransportReadings {
    /// Creates the counts of a new node, and the writer the node counts with.
    ///
    /// Give the writer to [`SyncedTransport::new`] or [`Song::new`](crate::sync::Song::new), and
    /// the readings to your program.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::TransportReadings;
    /// use tutti_units::Losses;
    ///
    /// let (counter, readings) = TransportReadings::new();
    /// counter.add(Losses::refused(1));
    /// assert_eq!(readings.transport_losses.get(), Losses::refused(1));
    /// ```
    #[must_use]
    pub fn new() -> (SharedCounterWriter<Losses>, Self) {
        let (writer, transport_losses) = shared_counter();
        (writer, Self { transport_losses })
    }
}

/// A processor's side of a value your program changes, one too big for a knob, such as a table.
///
/// The processor reads the newest value here without locking. The graph frees the old values
/// later, off the audio thread.
///
/// For a value your program sets, get one from [`Setting::reader`](crate::Setting::reader): the
/// setting then tells your program what was taken and from which frame. [`new`](Self::new) reads a
/// plain [`Publisher`], which tells nothing back.
///
/// # Examples
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_nodes_control::PublishedValueReader;
/// use tutti_units::Frame;
///
/// let publisher = Publisher::new(vec![1.0f32, 0.5]);
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// // In `prepare`.
/// let mut table = PublishedValueReader::new(&publisher, &mut cx);
/// assert!(!table.has_new_value());
///
/// publisher.publish(vec![0.25]);
/// assert!(table.has_new_value()); // what the processor's `wakes` returns
/// // In `process`, with the block's first frame of the node's output.
/// assert_eq!(table.read(Frame::new(512), |values| values[0]), 0.25);
/// assert!(!table.has_new_value());
/// ```
pub struct PublishedValueReader<T> {
    reader: Reader<T>,
    last_read_seq: u64,
    /// Where to record what is read, for the reader of a setting.
    running_record: Option<RunningWriter>,
}

impl<T> core::fmt::Debug for PublishedValueReader<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PublishedValueReader")
            .field("seen", &self.last_read_seq)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> PublishedValueReader<T> {
    /// Creates a reader of `publisher`. The value published now counts as already read.
    ///
    /// It may allocate, so call it from `prepare`.
    ///
    /// See [`PublishedValueReader`] for an example.
    #[must_use]
    pub fn new(publisher: &Publisher<T>, cx: &mut PrepareContext<'_>) -> Self {
        let mut reader = cx.reader(publisher);
        let last_read_seq = reader.lend().seq();
        Self {
            reader,
            last_read_seq,
            running_record: None,
        }
    }

    /// A reader of `publisher` that records in `running` what it reads.
    pub(crate) fn with_running_record(
        publisher: &Publisher<T>,
        cx: &mut PrepareContext<'_>,
        running: RunningWriter,
    ) -> Self {
        Self {
            running_record: Some(running),
            ..Self::new(publisher, cx)
        }
    }

    /// Calls `with` with the value published last, and returns its result.
    ///
    /// `first` is the block's first frame of the node's output, such as `Io::output_frame`. A
    /// [`Setting`](crate::Setting) says it is [running](crate::Setting::running) from there.
    ///
    /// See [`PublishedValueReader`] for an example.
    pub fn read<R>(&mut self, first: Frame, with: impl FnOnce(&T) -> R) -> R {
        self.read_new(first, |value, _| with(value))
    }

    /// Does what [`read`](Self::read) does, and also tells `with` whether the value is new.
    ///
    /// `is_new` is `true` when the value was published since the last `read` or `read_new`. Use
    /// this when a new value needs more work than reading it: a check with
    /// [`has_new_value`](Self::has_new_value) before `read` can miss a value published between the
    /// two.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::{Collector, Publisher};
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_nodes_control::PublishedValueReader;
    /// use tutti_units::Frame;
    ///
    /// let publisher = Publisher::new(1);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = PublishedValueReader::new(&publisher, &mut cx);
    /// publisher.publish(2);
    /// let mut read = |first| reader.read_new(first, |value, is_new| (*value, is_new));
    /// assert_eq!(read(Frame::ZERO), (2, true));
    /// assert_eq!(read(Frame::new(512)), (2, false));
    /// ```
    pub fn read_new<R>(&mut self, first: Frame, with: impl FnOnce(&T, bool) -> R) -> R {
        let loan = self.reader.lend();
        let seq = loan.seq();
        let is_new = seq != self.last_read_seq;
        self.last_read_seq = seq;
        let result = with(&loan, is_new);
        // After `with`: the value is taken once it has been used.
        if let Some(running) = &mut self.running_record {
            running.set(generation_of_seq(seq), first);
        }
        result
    }

    /// Calls `with` with the value published last, without taking it.
    ///
    /// For `prepare`, to work out what a processor starts from. No block has used the value, so
    /// [`Setting::running`](crate::Setting::running) does not move and
    /// [`has_new_value`](Self::has_new_value) answers as before.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_nodes_control::Setting;
    ///
    /// let setting = Setting::new(1);
    /// let number = setting.set(2);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = setting.reader(&mut cx);
    /// assert_eq!(reader.peek(|value| *value), 2);
    /// assert!(!setting.running().generation.has_reached(number));
    /// ```
    pub fn peek<R>(&mut self, with: impl FnOnce(&T) -> R) -> R {
        with(&self.reader.lend())
    }

    /// Does what [`peek`](Self::peek) does, and also tells `with` the number of the value: the
    /// one [`Setting::set`](crate::Setting::set) returned for it.
    ///
    /// For background work that prepares something for each new value. Compare the number with
    /// the last one you saw: [`has_new_value`](Self::has_new_value) is about what was
    /// [read](Self::read), which peeking does not change.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_nodes_control::Setting;
    ///
    /// let setting = Setting::new(1);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = setting.reader(&mut cx);
    /// let number = setting.set(2);
    /// let seen = reader.peek_with_generation(|value, generation| (*value, generation));
    /// assert_eq!(seen, (2, number));
    /// assert!(!setting.running().generation.has_reached(number));
    /// ```
    pub fn peek_with_generation<R>(&mut self, with: impl FnOnce(&T, Generation) -> R) -> R {
        let loan = self.reader.lend();
        with(&loan, generation_of_seq(loan.seq()))
    }

    /// Returns whether there is a value to [`read`](Self::read): one published since the last
    /// read, or for the reader of a [`Setting`](crate::Setting) one set before the processor was
    /// made and not read yet.
    ///
    /// Return this from the processor's `wakes`.
    ///
    /// See [`PublishedValueReader`] for an example.
    pub fn has_new_value(&mut self) -> bool {
        let seq = self.reader.lend().seq();
        seq != self.last_read_seq
            || self
                .running_record
                .as_ref()
                .is_some_and(|running| running.generation() != generation_of_seq(seq))
    }
}

/// The [`Generation`] of the publish numbered `seq`.
pub(crate) fn generation_of_seq(seq: u64) -> Generation {
    // A generation wraps, and is compared with `has_reached`.
    Generation::new(seq as u32)
}

/// The transport counts frames at another sample rate than the graph plays at.
///
/// `prepare` of a node that follows a transport fails with this.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error(
    "the transport counts frames at {} Hz and the graph renders at {} Hz",
    transport.get(),
    graph.get()
)]
pub struct TransportRateError {
    /// The sample rate of the transport.
    pub transport: SampleRate,
    /// The sample rate of the graph.
    pub graph: SampleRate,
}

/// The transport of a song as a node reads it: playing or stopped, at what beat and tempo.
///
/// A *transport* is the play head of a song. A node that follows one, such as a tempo-synced echo,
/// keeps this and reads it for each block. It takes the transport in force on each frame with
/// [`Transport::at`], or [`Transport::spans`] over a block, so that all nodes change on the same
/// frame.
///
/// # When your program changes the transport
///
/// A node may be asked for frames ahead of what is heard, to make up for latency. So a command
/// takes effect no earlier than the first frame no node has computed yet: the frames rendered,
/// plus the graph's output latency. A [`TransportPublisher`](crate::TransportPublisher) adds the
/// latency for you.
///
/// # What is counted
///
/// The `losses` count given to [`new`](Self::new) records two things:
///
/// - **Lost:** a change that arrived after the node had computed its frame. The node takes it from
///   its next frame, and a beat before that frame, such as the downbeat of a Play, is not given.
///   With a tempo from outside, known only as it comes, every change is lost. A transport made by
///   hand, not by a `Machine`, counts none.
/// - **Refused:** a transport published at another sample rate than the graph's. Its positions
///   would be wrong: at 44.1 kHz in a 48 kHz graph the song runs about 9 % fast.
///   [`read`](Self::read) gives `None` until a transport at the right rate arrives. A transport
///   replaced before the node read it is not counted.
///
/// # Examples
///
/// A transport at the wrong rate is refused and counted:
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::SyncedTransport;
/// use tutti_rt_metrics::shared_counter;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::Transport;
/// use tutti_units::{Bpm, Frame, Losses, SampleRate, Samples};
///
/// let at = |rate| {
///     let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
///     Transport::new(tempo, MeterMap::default(), rate, Samples::new(512))
/// };
/// let publisher = Publisher::new(at(SampleRate::HZ_48000));
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// let (counter, losses) = shared_counter();
/// let mut synced = SyncedTransport::new(&publisher, counter, &mut cx)?;
/// let block = Frame::ZERO..Frame::new(512);
/// assert!(synced.read(block.clone(), |transport| transport.is_some()));
///
/// publisher.publish(at(SampleRate::HZ_44100));
/// assert!(synced.read(block, |transport| transport.is_none()));
/// assert_eq!(losses.get(), Losses::refused(1));
/// # Ok::<(), tutti_nodes_control::TransportRateError>(())
/// ```
#[derive(Debug)]
pub struct SyncedTransport {
    reader: TransportReader,
    /// The graph's.
    rate: SampleRate,
    losses: SharedCounterWriter<Losses>,
    /// The end of the block read last, or 0 when none was followed: the frames before it are
    /// rendered.
    rendered_end: Frame,
    /// The changes that come before it.
    rendered_change_count: u64,
    /// Whether nothing has been read yet, so that the first read is new.
    is_first_read: bool,
}

/// The transport of a [`TransportSource`] as one processor reads it, and what it read last.
#[derive(Debug)]
enum TransportReader {
    Published(PublishedValueReader<Transport>),
    Host {
        snapshots: SeqLockReader<HostSnapshot>,
        /// The write of the snapshot `host` was restored from.
        last_snapshot_seq: u64,
        /// This reader's own, so that nothing changes it while the node reads.
        restored_transport: Box<HostTransport>,
    },
}

impl TransportReader {
    /// Calls `with` with the transport in force, and whether it is another one than in the last
    /// call.
    fn read<R>(&mut self, first: Frame, with: impl FnOnce(&Transport, bool) -> R) -> R {
        match self {
            Self::Published(published) => published.read_new(first, with),
            Self::Host {
                snapshots,
                last_snapshot_seq,
                restored_transport,
            } => {
                // The host's transport is written before the graph renders, so no write overlaps the
                // copy. One that did would leave this one in force until the next call.
                let is_new_value = match snapshots.read_once() {
                    Attempt::Stable(seq, snapshot) if seq != *last_snapshot_seq => {
                        restored_transport.restore(&snapshot);
                        *last_snapshot_seq = seq;
                        true
                    }
                    _ => false,
                };
                with(restored_transport.transport(), is_new_value)
            }
        }
    }

    /// Calls `with` with the transport read last, or with `None` when there is another one since.
    fn with_unchanged_transport<R>(&mut self, with: impl FnOnce(Option<&Transport>) -> R) -> R {
        match self {
            Self::Published(published) => {
                let loan = published.reader.lend();
                with((loan.seq() == published.last_read_seq).then_some(&*loan))
            }
            Self::Host {
                snapshots,
                last_snapshot_seq,
                restored_transport,
            } => {
                let is_same = matches!(snapshots.read_once(), Attempt::Stable(seq, _) if seq == *last_snapshot_seq);
                with(is_same.then_some(restored_transport.transport()))
            }
        }
    }
}

impl SyncedTransport {
    /// Reads `transport` for a node of the graph `cx` prepares, counting in `losses`.
    ///
    /// Call it from `prepare`.
    ///
    /// # Errors
    ///
    /// Returns [`TransportRateError`] if the transport now counts frames at another sample rate
    /// than the graph's.
    ///
    /// See [`SyncedTransport`] for an example.
    pub fn new(
        transport: impl Into<TransportSource>,
        losses: SharedCounterWriter<Losses>,
        cx: &mut PrepareContext<'_>,
    ) -> Result<Self, TransportRateError> {
        let rate = cx.config().sample_rate();
        let mut reading = match transport.into().0 {
            TransportOrigin::Published {
                publisher,
                notifiers,
                ..
            } => {
                // The node's background work is asked again after each change of the song.
                notifiers.add(cx.notifier());
                TransportReader::Published(PublishedValueReader::new(&publisher, cx))
            }
            TransportOrigin::Host(host) => {
                let reading = TransportReader::Host {
                    snapshots: host.snapshots.clone(),
                    last_snapshot_seq: 0,
                    restored_transport: Box::new(HostTransport::new(host.rate, host.max_block)),
                };
                TransportSource(TransportOrigin::Host(host)).add_change_notifier(cx.notifier());
                reading
            }
        };
        let transport = reading.read(Frame::ZERO, |transport, _| transport.sample_rate());
        if transport != rate {
            return Err(TransportRateError {
                transport,
                graph: rate,
            });
        }
        Ok(Self {
            reader: reading,
            rate,
            losses,
            rendered_end: Frame::ZERO,
            rendered_change_count: 0,
            is_first_read: true,
        })
    }

    /// Calls `with` with the transport to compute the frames of `block` by.
    ///
    /// It is the newest one your program or the host gave. `with` gets `None` if that one has the
    /// wrong sample rate. The transport on one frame of `block` is [`Transport::at`] of it.
    ///
    /// An empty `block` computes nothing: a node reads its starting values in `prepare` that way.
    ///
    /// See [`SyncedTransport`] for an example.
    pub fn read<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(Option<&Transport>) -> R,
    ) -> R {
        self.read_new(block, |transport, _| with(transport))
    }

    /// Does what [`read`](Self::read) does, and also tells `with` whether the transport is new.
    ///
    /// `is_new` is `true` when the transport is not the one of the last `read` or `read_new`, and
    /// on the first of these calls. A processor that keeps something worked out from the
    /// transport, such as what a clip reads next, works it out again then. There is no call that
    /// asks without reading: a transport given between the question and the read would be missed.
    ///
    /// - [`wakes`](Self::wakes) reads nothing: the next `read_new` still says it is new.
    /// - A transport with the wrong sample rate is new once, with `None`.
    /// - A host's transport is new when the host jumped or changed, and not while it plays on.
    ///   One that was being written during the call is left for the next, which says it is new.
    /// - A read of an empty block counts as any other.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::{PrepareContext, RenderConfig};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_timeline::Transport;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::{SyncedTransport, TransportPublisher};
    /// use tutti_rt_metrics::shared_counter;
    /// use tutti_timeline::{At, Command};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let (counter, _) = shared_counter();
    /// let mut synced = SyncedTransport::new(&transport, counter, &mut cx)?;
    /// let mut is_new = |first: u64| {
    ///     let block = Frame::new(first)..Frame::new(first + 512);
    ///     synced.read_new(block, |_, is_new| is_new)
    /// };
    /// assert!(is_new(0));
    /// assert!(!is_new(512));
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::new(1_024))?;
    /// assert!(is_new(1_024));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn read_new<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(Option<&Transport>, bool) -> R,
    ) -> R {
        let Self {
            reader,
            rate,
            losses,
            rendered_end,
            rendered_change_count,
            is_first_read,
        } = self;
        reader.read(block.start, |transport, is_new_value| {
            // Taken also when the value is new, so that one value is not new twice.
            let was_first_read = std::mem::take(is_first_read);
            let is_new = is_new_value || was_first_read;
            if transport.sample_rate() != *rate {
                if is_new_value {
                    losses.add(Losses::refused(1));
                }
                *rendered_end = Frame::ZERO;
                return with(None, is_new);
            }
            if is_new_value && *rendered_end > Frame::ZERO {
                let late = transport.changes_before(*rendered_end);
                losses.add(Losses::lost(late.saturating_sub(*rendered_change_count)));
            }
            if block.start < block.end {
                *rendered_end = block.end;
            }
            *rendered_change_count = transport.changes_before(*rendered_end);
            with(Some(transport), is_new)
        })
    }

    /// Returns whether a sleeping node must be called for the block of `frames` frames at `first`.
    ///
    /// It must when a new transport arrived since the last [`read`](Self::read), or a queued change
    /// comes before the block ends. Return this from the processor's `wakes`.
    ///
    /// ```
    /// use tutti_nodes_control::SyncedTransport;
    /// use tutti_units::{Frame, Samples};
    ///
    /// fn wakes(transport: &mut SyncedTransport, first: Frame, frames: Samples) -> bool {
    ///     transport.wakes(first, frames)
    /// }
    /// ```
    pub fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        let Self {
            reader,
            rate,
            rendered_end,
            rendered_change_count,
            ..
        } = self;
        reader.with_unchanged_transport(|transport| {
            let Some(transport) = transport else {
                return true;
            };
            if transport.sample_rate() != *rate {
                return false;
            }
            let end = first + frames;
            if transport.changes_before(end) != *rendered_change_count {
                return true;
            }
            *rendered_end = end;
            false
        })
    }
}

/// Returns where `frame` falls on a grid of lines `grid` beats apart, such as every beat.
///
/// The result is the number of the last line and how far past it the frame is, from 0 to 1. While
/// the transport plays, the fraction is exactly 0 on the frame a line falls on. While it is
/// stopped, the place is that of the beat it stands on, on every frame. It is
/// [`Transport::grid_position_at`] in the first case.
///
/// Returns `None` if `grid` is not finite and above zero.
///
/// # Examples
///
/// Stopped on beat 2.25, with a line every beat:
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::transport_grid_position;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let stopped = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Stopped { beat: Beat::new(2.25) })
///     .unwrap();
///
/// let at = transport_grid_position(&stopped, BeatDuration::new(1.0), Frame::new(48_000)).unwrap();
/// assert_eq!((at.index, at.fraction), (2, 0.25));
/// assert!(transport_grid_position(&stopped, BeatDuration::new(0.0), Frame::ZERO).is_none());
/// ```
#[must_use]
pub fn transport_grid_position(
    transport: &Transport,
    grid: BeatDuration,
    frame: Frame,
) -> Option<GridPosition> {
    match transport.playback() {
        Playback::Playing { .. } => transport.grid_position_at(grid, frame),
        Playback::Stopped { .. } => {
            transport.grid_position_of(grid, transport.position_at(frame).beat)
        }
    }
}

/// Returns how many cycles of `length` beats have passed at `frame`, and how fast they pass there.
///
/// This is what a tempo-synced wave needs: its position and its speed. The count is
/// [`transport_grid_position`] as one number, so it is whole on a line's frame. The speed is in
/// cycles per second, and 0 while the transport is stopped.
///
/// A `length` that is not finite and above zero gives `(0.0, Hz::ZERO)`.
///
/// # Examples
///
/// At 120 beats per minute, a one-beat cycle passes twice a second:
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::transport_grid_cycles;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
///     .unwrap();
///
/// // Frame 36 000 is three quarters of a second in: a beat and a half.
/// let (cycles, speed) = transport_grid_cycles(&playing, BeatDuration::new(1.0), Frame::new(36_000));
/// assert_eq!((cycles, speed), (1.5, Hz::new(2.0)));
/// ```
#[must_use]
pub fn transport_grid_cycles(
    transport: &Transport,
    length: BeatDuration,
    frame: Frame,
) -> (f64, Hz) {
    let Some(at) = transport_grid_position(transport, length, frame) else {
        return (0.0, Hz::ZERO);
    };
    let rate = match transport.playback() {
        Playback::Playing { .. } => {
            Hz::new(transport.position_at(frame).tempo.get() / 60.0 / length.get())
        }
        Playback::Stopped { .. } => Hz::ZERO,
    };
    (at.index as f64 + at.fraction, rate)
}
