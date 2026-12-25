//! [`Published`], [`SyncedTransport`], [`TransportReadings`], [`transport_grid_position`] and [`transport_grid_cycles`].

use arc_lend::{Publisher, Reader};
use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::{GridPosition, Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// What an app reads of a node that follows a transport and counts nothing else. A clone reads the
/// same counts.
#[derive(Clone, Debug, Default)]
pub struct TransportReadings {
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`), since the node was built: [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

/// The reader of a value published through an [`arc_lend::Publisher`], and the publication it read
/// last: how a processor reads a setting that is no number, or the transport of a synced node, and
/// tells whether it must wake for a new one.
///
/// A node builds it in `Node::prepare`, with [`Published::new`], which names the reader's cell
/// through [`PrepareContext::reader`], so that the graph frees the cell's old values
/// ([N110](https://github.com/tutti-audio/tutti-nodes/blob/main/docs/reference/src/conventions/node-conventions.md#n110)).
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_nodes_control::Published;
///
/// let publisher = Publisher::new(1_u32);
/// let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// let mut cx = PrepareContext::new(&config, &mut collector);
/// let mut published = Published::new(&publisher, &mut cx);
/// assert_eq!(collector.len(), 1);
/// publisher.publish(2);
/// assert!(published.written());
/// assert_eq!(published.read(|value| *value), 2);
/// assert!(!published.written());
/// ```
pub struct Published<T> {
    reader: Reader<T>,
    seen: u64,
}

impl<T> core::fmt::Debug for Published<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Published")
            .field("seen", &self.seen)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> Published<T> {
    /// Reads the cell of `publisher` through a reader `cx` builds, which names the cell. The value
    /// in force now counts as read. It may allocate, so it is called from `prepare`.
    #[must_use]
    pub fn new(publisher: &Publisher<T>, cx: &mut PrepareContext<'_>) -> Self {
        let mut reader = cx.reader(publisher);
        let seen = reader.lend().seq();
        Self { reader, seen }
    }

    /// Calls `with` with the setting published last.
    pub fn read<R>(&mut self, with: impl FnOnce(&T) -> R) -> R {
        let loan = self.reader.lend();
        self.seen = loan.seq();
        with(&loan)
    }

    /// Whether a setting was published since the last [`read`](Self::read).
    pub fn written(&mut self) -> bool {
        self.reader.lend().seq() != self.seen
    }
}

/// A transport that counts frames at another rate than the graph's: what a synced node's
/// `prepare` refuses it by.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error(
    "the transport counts frames at {} Hz and the graph renders at {} Hz",
    transport.get(),
    graph.get()
)]
pub struct TransportRateError {
    /// The rate of the transport.
    pub transport: SampleRate,
    /// The rate of the graph.
    pub graph: SampleRate,
}

/// The transport of a synced node, which the node follows only while it counts frames at the
/// graph's rate.
///
/// A node reads the transport at its output frame, which latency compensation puts ahead of the
/// block being rendered, by another distance for each node. A [`Transport`] says when the changes
/// queued after it come, so a node [reads](Self::read) the block it is to render, takes the
/// transport in force on each frame ([`Transport::at`], or [`Transport::spans`] over the block),
/// and changes on the frame every other node changes on. An app gives its
/// [`Machine`](tutti_timeline::Machine) each command with the first frame no node has rendered: the
/// frames rendered, and the graph's output latency after them.
///
/// Two things are counted in the `losses` it is built with:
///
/// - as lost, each change published after the node rendered its frame. The node takes it on from
///   its next frame, and a beat before that frame (the downbeat of a Play included) is not given.
///   Under a tempo from outside, which is known only as it comes, every change is one. The changes
///   are those a [`Machine`](tutti_timeline::Machine) made: a transport made by hand counts none.
/// - as refused, each publication of a transport at another rate. Its positions would be read at
///   frames that are not its own (at 44.1 kHz in a 48 kHz graph the song runs about 9 % fast).
///   [`new`](Self::new) refuses such a transport, and [`read`](Self::read) gives `None` until one at
///   the graph's rate is published: what the node does then is in its own documentation. A
///   publication that another replaced before the node read it is not counted.
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::SyncedTransport;
/// use tutti_rt_metrics::SharedCounter;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::Transport;
/// use tutti_units::{Bpm, Frame, Losses, SampleRate, Samples};
///
/// let at = |rate| {
///     let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
///     Transport::new(tempo, MeterMap::default(), rate, Samples::new(512))
/// };
/// let publisher = Publisher::new(at(SampleRate::HZ_48000));
/// let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// let mut cx = PrepareContext::new(&config, &mut collector);
/// let losses = SharedCounter::new();
/// let mut synced = SyncedTransport::new(&publisher, losses.clone(), &mut cx)?;
/// publisher.publish(at(SampleRate::HZ_44100));
/// let block = Frame::ZERO..Frame::new(512);
/// assert!(synced.read(block, |transport| transport.is_none()));
/// assert_eq!(losses.get(), Losses::refused(1));
/// # Ok::<(), tutti_nodes_control::TransportRateError>(())
/// ```
#[derive(Debug)]
pub struct SyncedTransport {
    published: Published<Transport>,
    /// The graph's.
    rate: SampleRate,
    losses: SharedCounter<Losses>,
    /// The end of the block read last, or 0 when none was followed: the frames before it are
    /// rendered.
    rendered: Frame,
    /// The changes that come before it.
    changes: u64,
}

impl SyncedTransport {
    /// Reads the transport of `publisher`, as [`Published::new`] does, for a node of the graph `cx`
    /// prepares, and counts in `losses` what the node does not follow, or not in time. It is called
    /// from `prepare`.
    ///
    /// # Errors
    ///
    /// [`TransportRateError`] when the transport published now counts frames at another rate than
    /// the graph's.
    pub fn new(
        publisher: &Publisher<Transport>,
        losses: SharedCounter<Losses>,
        cx: &mut PrepareContext<'_>,
    ) -> Result<Self, TransportRateError> {
        let rate = cx.config().sample_rate();
        let mut published = Published::new(publisher, cx);
        let transport = published.read(Transport::sample_rate);
        if transport != rate {
            return Err(TransportRateError {
                transport,
                graph: rate,
            });
        }
        Ok(Self {
            published,
            rate,
            losses,
            rendered: Frame::ZERO,
            changes: 0,
        })
    }

    /// Calls `with` with the transport published last, to render the frames of `block` by, or with
    /// `None` when it counts frames at another rate than the graph's. An empty `block` renders
    /// nothing: a node reads what it starts with from `prepare` by one.
    ///
    /// The transport is the one in force before the first change still queued: the one on a frame of
    /// `block` is [`Transport::at`] of it.
    pub fn read<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(Option<&Transport>) -> R,
    ) -> R {
        let loan = self.published.reader.lend();
        let new = loan.seq() != self.published.seen;
        self.published.seen = loan.seq();
        if loan.sample_rate() != self.rate {
            if new {
                self.losses.add(Losses::refused(1));
            }
            self.rendered = Frame::ZERO;
            return with(None);
        }
        if new && self.rendered > Frame::ZERO {
            let changes = loan.changes_before(self.rendered);
            self.losses
                .add(Losses::lost(changes.saturating_sub(self.changes)));
        }
        if block.start < block.end {
            self.rendered = block.end;
        }
        self.changes = loan.changes_before(self.rendered);
        with(Some(&loan))
    }

    /// Whether a skipped node has to be called for the block of `frames` frames at `first`, as
    /// [`Processor::wakes`](tutti_graph_node::Processor::wakes) is asked: a transport was published
    /// since the last [`read`](Self::read), or a queued change comes before the block ends.
    pub fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        let loan = self.published.reader.lend();
        if loan.seq() != self.published.seen {
            return true;
        }
        if loan.sample_rate() != self.rate {
            return false;
        }
        let end = first + frames;
        if loan.changes_before(end) != self.changes {
            return true;
        }
        self.rendered = end;
        false
    }
}

/// Where a synced node is on the grid of `grid` at `frame`, or `None` when `grid` is not finite and
/// longer than zero.
///
/// While playing this is [`Transport::grid_position_at`], whose fraction is exactly 0 on the frame
/// a line falls on. A stopped transport stays on its beat: the place is that beat's, the same at
/// every frame.
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::transport_grid_position;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};
///
/// let stopped = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     MeterMap::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Stopped { beat: Beat::new(2.25) })
/// .unwrap();
/// let at = transport_grid_position(&stopped, BeatDuration::new(1.0), Frame::new(48_000)).unwrap();
/// assert_eq!((at.index, at.fraction), (2, 0.25));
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

/// The cycles of `length` beats that have passed at `frame` on a transport's grid, and the rate they
/// pass at there: 0 while the transport is stopped.
///
/// A cycle is a span of the grid of `length`: its index is the line in force and the rest the
/// fraction past it, as [`transport_grid_position`] reads them, so the cycles are whole on a line's
/// frame. A length that is not above zero and finite has no grid, and no cycle: `(0.0, Hz::ZERO)`.
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::transport_grid_cycles;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples};
///
/// let playing = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     MeterMap::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing {
///     since: Frame::ZERO,
///     from: Beat::ZERO,
/// })
/// .unwrap();
/// let (cycles, rate) = transport_grid_cycles(&playing, BeatDuration::new(1.0), Frame::new(36_000));
/// assert_eq!((cycles, rate), (1.5, Hz::new(2.0)));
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
