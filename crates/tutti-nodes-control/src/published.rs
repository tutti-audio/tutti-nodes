//! [`Published`], [`transport_grid_position`] and [`transport_grid_cycles`].

use arc_lend::{Publisher, Reader};
use tutti_graph_node::PrepareContext;
use tutti_timeline::{GridPosition, Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz};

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
///     recording: false,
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
