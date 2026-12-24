//! [`Published`] and [`transport_grid_position`].

use arc_lend::Reader;
use tutti_timeline::{GridPosition, Playback, Transport};
use tutti_units::{BeatDuration, Frame};

/// The reader of a value published through an [`arc_lend::Publisher`], and the publication it read
/// last: how a processor reads a setting that is no number, or the transport of a synced node, and
/// tells whether it must wake for a new one.
///
/// ```
/// use arc_lend::Publisher;
/// use tutti_nodes_control::Published;
///
/// let publisher = Publisher::new(1_u32);
/// let mut published = Published::new(publisher.reader());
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
    /// Reads through `reader`, which is built on the control side. The value in force now counts
    /// as read.
    #[must_use]
    pub fn new(mut reader: Reader<T>) -> Self {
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
