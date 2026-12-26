//! [`TransportSource`] and [`HostTransportWriter`].

use arc_lend::Publisher;
use tutti_rt_seqlock::{SeqLockReader, SeqLockWriter};
use tutti_timeline::{HostPosition, HostSnapshot, HostTransport, Transport};
use tutti_units::{Frame, SampleRate, Samples};

/// The transport a synced node follows: one an app publishes, or one a host dictates block by block.
///
/// An app has a [`Machine`](tutti_timeline::Machine) and publishes each transport it makes through
/// a [`Publisher`]. A graph inside a plugin follows its host, through the source of a
/// [`HostTransportWriter`]. A synced node takes either, as `impl Into<TransportSource>`:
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
///
/// A clone is a source of the same transport.
#[derive(Clone, Debug)]
pub struct TransportSource(pub(crate) Source);

#[derive(Clone, Debug)]
pub(crate) enum Source {
    Published(Publisher<Transport>),
    Host(HostSource),
}

/// The reading end of a [`HostTransportWriter`], and what the transport of each reader is made with.
#[derive(Clone, Debug)]
pub(crate) struct HostSource {
    pub(crate) snapshots: SeqLockReader<HostSnapshot>,
    pub(crate) rate: SampleRate,
    pub(crate) max_block: Samples,
}

impl From<Publisher<Transport>> for TransportSource {
    fn from(publisher: Publisher<Transport>) -> Self {
        Self(Source::Published(publisher))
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

/// The transport of a graph whose host says where it is at the start of each block, as the host of
/// a plugin does.
///
/// Give the nodes its [`source`](Self::source), and call [`update`](Self::update) with what the
/// host says before each block is rendered. The nodes follow it in that block, on the audio thread:
/// nothing is published by another one. [`HostTransport`] says what counts as a jump and what is
/// not known of a host.
///
/// A node that latency compensation puts ahead of the block has rendered some of the frames the host
/// speaks of. It follows the tempo and the loop it was told last there, and takes a change on from
/// its next frame, which [`SyncedTransport`](crate::SyncedTransport) counts as lost.
///
/// ```
/// use tutti_nodes_control::HostTransportWriter;
/// use tutti_timeline::HostPosition;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let mut transport = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
/// let source = transport.source();
/// // For each block, with the frames rendered before it:
/// transport.update(
///     Frame::ZERO,
///     HostPosition {
///         playing: true,
///         beat: Some(Beat::new(8.0)),
///         tempo: Bpm::new(96.0),
///         ..HostPosition::default()
///     },
/// );
/// # let _ = source;
/// ```
#[derive(Debug)]
pub struct HostTransportWriter {
    host: HostTransport,
    snapshots: SeqLockWriter<HostSnapshot>,
}

impl HostTransportWriter {
    /// Creates a transport stopped on beat 0, for a graph at `rate` whose largest block is `max_block`.
    ///
    /// A node of a graph at another rate refuses it. A `max_block` under the graph's keeps loops that
    /// go round more than once in a block, which a transport does not follow.
    #[must_use]
    pub fn new(rate: SampleRate, max_block: Samples) -> Self {
        let host = HostTransport::new(rate, max_block);
        let mut snapshots = SeqLockWriter::new();
        snapshots.write(host.snapshot());
        Self { host, snapshots }
    }

    /// The source to give the synced nodes.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource(Source::Host(HostSource {
            snapshots: self.snapshots.reader(),
            rate: self.host.transport().sample_rate(),
            max_block: self.host.transport().max_block(),
        }))
    }

    /// Takes what the host says of the block about to be rendered, whose first frame is `frame` of
    /// the graph's outputs, and returns whether that changed the transport.
    ///
    /// It allocates nothing and does not wait. A host that plays on changes nothing, so a node that
    /// is idle stays skipped.
    pub fn update(&mut self, frame: Frame, host: HostPosition) -> bool {
        let changed = self.host.update(frame, host);
        if changed {
            self.snapshots.write(self.host.snapshot());
        }
        changed
    }
}
