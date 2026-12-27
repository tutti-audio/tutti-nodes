//! Where a synced node's transport comes from.

use std::sync::Arc;

use arc_lend::{Publisher, Reader};
use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_rt_lock::Mutex;
use tutti_rt_seqlock::{SeqLockReader, SeqLockWriter};
use tutti_timeline::{HostPosition, HostSnapshot, HostTransport, Locates, Transport};
use tutti_units::{Frame, SampleRate, Samples};

use crate::notifier_list::NotifierList;

/// The transport a node follows: your program's, or a plugin host's.
///
/// Your program changes the song through a [`TransportPublisher`](crate::TransportPublisher). One
/// that runs a [`Machine`](tutti_timeline::Machine) itself publishes each transport it makes
/// through a [`Publisher`]. A graph inside a plugin follows its host, through a
/// [`HostTransportWriter`]. Clones give the same transport.
///
/// A node's processor reads it through a [`SyncedTransport`](crate::SyncedTransport). Your
/// program's threads and a node's background work read [`current`](Self::current).
///
/// Two are equal if they give one transport: from one
/// [`TransportPublisher`](crate::TransportPublisher) or one [`HostTransportWriter`].
///
/// Two made separately from one bare [`Publisher`], as by `TransportSource::from(&publisher)`
/// twice, are not equal: convert once and keep clones. Where a node is built again when what it
/// was made with changes, an unequal source builds it again every time. Nothing is notified of a
/// bare publisher's changes either.
///
/// # Examples
///
/// A node's constructor takes either one:
///
/// ```
/// use arc_lend::Publisher;
/// use tutti_nodes_control::{HostTransportWriter, TransportSource};
/// use tutti_timeline::Transport;
/// use tutti_units::{SampleRate, Samples};
///
/// fn synced(transport: impl Into<TransportSource>) -> TransportSource {
///     transport.into()
/// }
///
/// let publisher = Publisher::new(Transport::new(
///     tutti_tempo::TempoMap::constant(tutti_units::Bpm::new(120.0).unwrap()),
///     tutti_music::MeterMap::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// ));
/// let host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
/// synced(&publisher);
/// synced(host.source());
/// ```
#[derive(Clone, Debug)]
pub struct TransportSource(pub(crate) TransportOrigin);

/// Equal when both give one transport: see [`TransportSource`](Self) for what to keep.
impl PartialEq for TransportSource {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (
                TransportOrigin::Published { notifiers, .. },
                TransportOrigin::Published {
                    notifiers: other, ..
                },
            ) => notifiers.is_same_list(other),
            (TransportOrigin::Host(host), TransportOrigin::Host(other)) => {
                Arc::ptr_eq(&host.writer_identity, &other.writer_identity)
            }
            _ => false,
        }
    }
}

impl Eq for TransportSource {}

impl TransportSource {
    /// Returns the transport as it is now, with the changes that wait.
    ///
    /// It allocates or takes a lock, so do not call it on the audio thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::HostTransportWriter;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    /// assert_eq!(host.source().current().sample_rate(), SampleRate::HZ_48000);
    /// ```
    #[must_use]
    pub fn current(&self) -> Arc<Transport> {
        match &self.0 {
            TransportOrigin::Published { publisher, .. } => publisher.current(),
            TransportOrigin::Host(host) => {
                let mut transport = HostTransport::new(host.rate, host.max_block);
                if let Some(snapshot) = host.snapshots.read() {
                    transport.restore(&snapshot);
                }
                Arc::new(transport.transport().clone())
            }
        }
    }

    /// Returns how many times the song has been moved on purpose, counting the moves that wait.
    ///
    /// For a node's [`Readiness`](tutti_graph_node::Readiness): a node that has read for this
    /// count is ready for every move that was given. A seek at a beat while the song is stopped
    /// has no frame yet and is not counted.
    ///
    /// It allocates or takes a lock, so do not call it on the audio thread.
    ///
    /// # Examples
    ///
    /// A seek that waits is counted:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::{Beat, Frame};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let source = transport.source();
    /// let later = At::Frame(Frame::new(48_000));
    /// transport.command(Command::Seek { to: Beat::new(8.0), at: later }, Frame::ZERO)?;
    ///
    /// assert_eq!(source.current().locates().get(), 0);
    /// assert_eq!(source.locates().get(), 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn locates(&self) -> Locates {
        // Held over the read, so that commands are not kept or given back during it.
        let held_back = match &self.0 {
            TransportOrigin::Published {
                held_back_locates, ..
            } => Some(held_back_locates.lock()),
            TransportOrigin::Host(_) => None,
        };
        let counted = count_locates(&self.current());
        Locates::new(
            held_back
                .map_or(0, |held_back| *held_back)
                .max(counted.get()),
        )
    }

    /// Has `notifier` notified after each change of the song.
    ///
    /// A [`SyncedTransport`](crate::SyncedTransport) does this for the node being prepared, so
    /// call this only for work that has none. A notifier is forgotten once it is
    /// [closed](Notifier::is_closed). A source made from a bare [`Publisher`] notifies nothing.
    ///
    /// It allocates, so do not call it on the audio thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_nodes_control::HostTransportWriter;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.notifier();
    /// host.source().add_change_notifier(notifier);
    /// ```
    pub fn add_change_notifier(&self, notifier: Notifier) {
        match &self.0 {
            TransportOrigin::Published { notifiers, .. } => notifiers.add(notifier),
            TransportOrigin::Host(host) => {
                let notifier = Arc::new(notifier);
                host.notifiers.update(|old| {
                    let open = old.iter().filter(|old| !old.is_closed()).cloned();
                    open.chain([Arc::clone(&notifier)]).collect()
                });
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum TransportOrigin {
    Published {
        publisher: Publisher<Transport>,
        notifiers: NotifierList,
        /// The moves of the commands kept from `publisher` while a graph is committed, or 0.
        /// Locked over each publish that keeps or gives back commands, so that no reader sees
        /// fewer moves than were given. No audio thread takes it.
        held_back_locates: Arc<Mutex<u64>>,
    },
    Host(HostTransportReader),
}

/// The reading end of a [`HostTransportWriter`], and what the transport of each reader is made
/// with.
#[derive(Clone, Debug)]
pub(crate) struct HostTransportReader {
    pub(crate) snapshots: SeqLockReader<HostSnapshot>,
    pub(crate) rate: SampleRate,
    pub(crate) max_block: Samples,
    /// The notifiers of the works that follow the host. The writer reads the list on the audio
    /// thread, so it is published and not locked.
    pub(crate) notifiers: Publisher<Vec<Arc<Notifier>>>,
    /// One for each writer.
    writer_identity: Arc<()>,
}

/// The count of moves that `transport` and the changes queued after it show.
pub(crate) fn count_locates(transport: &Transport) -> Locates {
    let mut last = transport;
    while let Some((_, next)) = last.next_change() {
        last = next;
    }
    // Counts only grow, so the last change has the highest.
    last.locates()
}

/// Nothing is notified of what is published through a bare [`Publisher`]: it has no way to tell
/// anyone. So work given to [`add_change_notifier`](TransportSource::add_change_notifier), and
/// that of a node with a [`SyncedTransport`](crate::SyncedTransport), sees a change only when it
/// next looks. Use a [`TransportPublisher`](crate::TransportPublisher) where that is too late.
impl From<Publisher<Transport>> for TransportSource {
    fn from(publisher: Publisher<Transport>) -> Self {
        Self(TransportOrigin::Published {
            publisher,
            notifiers: NotifierList::default(),
            held_back_locates: Arc::default(),
        })
    }
}

/// As from the publisher itself, which notifies nothing.
impl From<&Publisher<Transport>> for TransportSource {
    fn from(publisher: &Publisher<Transport>) -> Self {
        publisher.clone().into()
    }
}

impl From<&Self> for TransportSource {
    fn from(source: &Self) -> Self {
        source.clone()
    }
}

/// The transport of a graph inside a plugin, whose host says where it is before each block.
///
/// Give the nodes its [`source`](Self::source), and call [`update`](Self::update) before each
/// block. The nodes follow in that same block, with no other thread involved. [`HostTransport`]
/// says what counts as a jump, and what a host does not tell.
///
/// A node ahead of the block, to make up for latency, has computed some of the frames the host
/// speaks of. It takes a change from its next frame, and
/// [`SyncedTransport`](crate::SyncedTransport) counts it as lost.
///
/// # Examples
///
/// ```
/// use tutti_nodes_control::HostTransportWriter;
/// use tutti_timeline::HostPosition;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let mut transport = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
/// let source = transport.source(); // for the nodes
///
/// let playing = HostPosition {
///     playing: true,
///     beat: Some(Beat::new(8.0)),
///     tempo: Bpm::new(120.0),
///     ..HostPosition::default()
/// };
/// // Before the first block: the host started to play.
/// assert!(transport.update(Frame::ZERO, playing));
///
/// // 480 frames later it has played on 0.02 beats, which is no change.
/// let later = HostPosition { beat: Some(Beat::new(8.02)), ..playing };
/// assert!(!transport.update(Frame::new(480), later));
/// # let _ = source;
/// ```
#[derive(Debug)]
pub struct HostTransportWriter {
    transport: HostTransport,
    snapshots: SeqLockWriter<HostSnapshot>,
    notifiers: Publisher<Vec<Arc<Notifier>>>,
    /// This writer's side of `notifiers`.
    notifier_reader: Reader<Vec<Arc<Notifier>>>,
    writer_identity: Arc<()>,
}

impl HostTransportWriter {
    /// Creates a transport stopped on beat 0, for a graph at `rate` with blocks of up to
    /// `max_block`.
    ///
    /// A node in a graph at another sample rate refuses it. If `max_block` is under the graph's, a
    /// host's loop may be shorter than a block, which a transport does not follow.
    ///
    /// See [`HostTransportWriter`] for an example.
    #[must_use]
    pub fn new(rate: SampleRate, max_block: Samples) -> Self {
        let transport = HostTransport::new(rate, max_block);
        let mut snapshots = SeqLockWriter::new();
        snapshots.write(transport.snapshot());
        let notifiers = Publisher::new(Vec::new());
        let notifier_reader = notifiers.reader();
        Self {
            transport,
            snapshots,
            notifiers,
            notifier_reader,
            writer_identity: Arc::new(()),
        }
    }

    /// Returns the source to give the synced nodes.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource(TransportOrigin::Host(HostTransportReader {
            snapshots: self.snapshots.reader(),
            rate: self.transport.transport().sample_rate(),
            max_block: self.transport.transport().max_block(),
            notifiers: self.notifiers.clone(),
            writer_identity: Arc::clone(&self.writer_identity),
        }))
    }

    /// Takes what the host says of the block that starts on `frame`, and returns whether that
    /// changed the transport.
    ///
    /// `frame` counts the graph's output frames and does not go back. It neither allocates nor
    /// waits. A host that plays on changes nothing, so a sleeping node stays asleep.
    ///
    /// See [`HostTransportWriter`] for an example.
    pub fn update(&mut self, frame: Frame, host: HostPosition) -> bool {
        let changed = self.transport.update(frame, host);
        if changed {
            self.snapshots.write(self.transport.snapshot());
            self.notifier_reader
                .lend()
                .iter()
                .for_each(|notifier| notifier.notify());
        }
        changed
    }
}

impl From<&HostTransportWriter> for TransportSource {
    fn from(host: &HostTransportWriter) -> Self {
        host.source()
    }
}
