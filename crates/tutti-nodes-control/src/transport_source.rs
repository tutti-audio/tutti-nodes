//! Where a synced node's transport comes from.

use arc_lend::Publisher;
use tutti_rt_seqlock::{SeqLockReader, SeqLockWriter};
use tutti_timeline::{HostPosition, HostSnapshot, HostTransport, Transport};
use tutti_units::{Frame, SampleRate, Samples};

use crate::transport_publisher::TransportNotifiers;

/// Where a synced node gets its transport: from your program, or from a plugin host.
///
/// Your program changes the song through a [`TransportPublisher`](crate::TransportPublisher). One
/// that runs a [`Machine`](tutti_timeline::Machine) itself publishes each transport it makes
/// through a [`Publisher`]. A graph inside a plugin follows its host, through a
/// [`HostTransportWriter`]. Clones give the same transport.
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
pub struct TransportSource(pub(crate) Source);

#[derive(Clone, Debug)]
pub(crate) enum Source {
    Published {
        publisher: Publisher<Transport>,
        notifiers: TransportNotifiers,
    },
    Host(HostSource),
}

/// The reading end of a [`HostTransportWriter`], and what the transport of each reader is made
/// with.
#[derive(Clone, Debug)]
pub(crate) struct HostSource {
    pub(crate) snapshots: SeqLockReader<HostSnapshot>,
    pub(crate) rate: SampleRate,
    pub(crate) max_block: Samples,
}

impl From<Publisher<Transport>> for TransportSource {
    fn from(publisher: Publisher<Transport>) -> Self {
        Self(Source::Published {
            publisher,
            notifiers: TransportNotifiers::default(),
        })
    }
}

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
    host: HostTransport,
    snapshots: SeqLockWriter<HostSnapshot>,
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
        let host = HostTransport::new(rate, max_block);
        let mut snapshots = SeqLockWriter::new();
        snapshots.write(host.snapshot());
        Self { host, snapshots }
    }

    /// Returns the source to give the synced nodes.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource(Source::Host(HostSource {
            snapshots: self.snapshots.reader(),
            rate: self.host.transport().sample_rate(),
            max_block: self.host.transport().max_block(),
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
        let changed = self.host.update(frame, host);
        if changed {
            self.snapshots.write(self.host.snapshot());
        }
        changed
    }
}
