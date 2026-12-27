//! The song's transport as your program changes it and the synced nodes read it.

use core::fmt;
use std::sync::Arc;

use arc_lend::{Publisher, Reader};
use tutti_graph_node::PrepareContext;
use tutti_timeline::{
    Command, CommandError, CommandId, FinishedCommand, Machine, Position, Transport, WaitingCommand,
};
use tutti_units::{Frame, Samples};

use crate::TransportSource;

/// Plays, stops and moves through a song, and hands every change to the nodes that follow it.
///
/// A *transport* is the play head of a song. This is a [`Machine`], which works out the frame each
/// command takes effect on, joined to the nodes that read the result. Make one, give each node `&`
/// of it, and then only send it commands. [`source`](Self::source) is what such a node takes, for
/// code that needs it as a value. Inside a plugin, whose host moves the song, use
/// [`HostTransportWriter`](crate::HostTransportWriter) instead.
///
/// It has no thread and no clock: you say which frame it is.
///
/// # Examples
///
/// A node reads a Play with no other call:
///
/// ```
/// use arc_lend::Collector;
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::{SyncedTransport, TransportPublisher};
/// use tutti_rt_metrics::shared_counter;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{At, Command, Transport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// let mut transport = TransportPublisher::new(start);
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// // In the node's `prepare`.
/// let (counter, _losses) = shared_counter();
/// let mut node = SyncedTransport::new(&transport, counter, &mut cx)?;
///
/// // In your program: play from frame 0, of which no node has computed any yet.
/// transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
///
/// // In the node's `process`: half a second on, at 120 beats a minute, is beat 1.
/// node.read(Frame::ZERO..Frame::new(512), |song| {
///     let position = song.unwrap().at(Frame::new(24_000)).position_at(Frame::new(24_000));
///     assert_eq!(position.beat, Beat::new(1.0));
/// });
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # While frames are rendered
///
/// Call [`advance`](Self::advance) with the frames rendered so far, now and then. It tells which
/// commands ended. The nodes change on the right frame also if you call it late.
///
/// # Latency
///
/// A node with latency after it computes frames before they are heard. Give the graph's latency to
/// [`set_latency`](Self::set_latency), and each command takes effect late enough for every node.
pub struct TransportPublisher {
    machine: Machine,
    /// Holds what `machine.transport()` returned at the last change.
    published: Publisher<Transport>,
    latency: Samples,
}

impl TransportPublisher {
    /// Creates a publisher that starts at `transport`, with no latency and nothing queued.
    ///
    /// Changes queued in `transport` are dropped, as by [`Machine::new`].
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn new(transport: Transport) -> Self {
        let machine = Machine::new(transport);
        let published = Publisher::new(machine.transport().clone());
        Self {
            machine,
            published,
            latency: Samples::ZERO,
        }
    }

    /// Returns what a node takes that follows this transport.
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource::from(&self.published)
    }

    /// Returns the transport to read, for a node that takes a [`PublishedTransport`].
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_timeline::Transport;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// let published = transport.published();
    /// assert_eq!(published.current().sample_rate(), SampleRate::HZ_48000);
    /// ```
    #[must_use]
    pub fn published(&self) -> PublishedTransport {
        PublishedTransport::from(&self.published)
    }

    /// Queues `command` and returns its number.
    ///
    /// `reachable` is the first frame that no node has rendered or is rendering, not counting
    /// latency: the [latency](Self::latency) is added here. The command takes effect on the frame
    /// its [`At`](tutti_timeline::At) names, and no earlier than that sum.
    ///
    /// It allocates, so do not call it on the audio thread.
    ///
    /// # Errors
    ///
    /// Returns a [`CommandError`] if the command can never take effect, or if
    /// [`Machine::CAPACITY`] commands wait. See [`Machine::command`].
    ///
    /// # Examples
    ///
    /// A play cannot be timed at a beat, which a stopped transport never reaches:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, CommandError, Transport};
    /// use tutti_units::{Beat, Frame};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let play = Command::Play { at: At::Beat(Beat::new(4.0)) };
    /// let refused = transport.command(play, Frame::ZERO);
    /// assert!(matches!(refused, Err(CommandError::PlayAtBeat(_))));
    /// ```
    pub fn command(
        &mut self,
        command: Command,
        reachable: Frame,
    ) -> Result<CommandId, CommandError> {
        let queued = self.machine.command(command, reachable + self.latency)?;
        if let Some(transport) = queued.transport {
            self.published.publish(transport.clone());
        }
        Ok(queued.id)
    }

    /// Returns whether [`command`](Self::command) would accept `command` now, if the queue has
    /// room for it.
    ///
    /// A full queue is not reported. It is full when [`pending`](Self::pending) equals
    /// [`Machine::CAPACITY`].
    ///
    /// # Errors
    ///
    /// As [`Machine::check`].
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// assert!(transport.check(&Command::Play { at: At::NextBar }).is_ok());
    /// ```
    pub fn check(&self, command: &Command) -> Result<(), CommandError> {
        self.machine.check(command)
    }

    /// Cancels the waiting commands that `predicate` returns `true` for, gives them back and
    /// hands the change to the nodes.
    ///
    /// `reachable` is as for [`command`](Self::command): the [latency](Self::latency) is added
    /// here. A command that takes effect before that sum is past cancelling. A cancelled command is
    /// never in [`finished`](Self::finished). See [`Machine::cancel_if`].
    ///
    /// It allocates, so do not call it on the audio thread.
    ///
    /// # Examples
    ///
    /// Take back a Play that waits for the next bar:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let play = transport.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
    ///
    /// let cancelled = transport.cancel_if(Frame::new(1_000), |id, _| id == play);
    /// assert_eq!(cancelled.len(), 1);
    /// assert_eq!(transport.pending(), 0);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use = "the cancelled commands are lost"]
    pub fn cancel_if(
        &mut self,
        reachable: Frame,
        predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> Vec<WaitingCommand> {
        let cancelled = self.machine.cancel_if(reachable + self.latency, predicate);
        if let Some(transport) = cancelled.transport {
            self.published.publish(transport.clone());
        }
        cancelled.commands
    }

    /// Returns the latency added to the frame of each command.
    ///
    /// See [`set_latency`](Self::set_latency) for an example.
    #[must_use]
    pub fn latency(&self) -> Samples {
        self.latency
    }

    /// Sets the latency of the graph the nodes are in: how far a node may be ahead of what is
    /// heard.
    ///
    /// It counts for the commands given from now on. A command already queued keeps the earliest
    /// frame it was given with.
    ///
    /// # Examples
    ///
    /// With 100 frames of latency, "at once" is 100 frames further on:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, Transport};
    /// use tutti_units::{Frame, Samples};
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// transport.set_latency(Samples::new(100));
    /// assert_eq!(transport.latency(), Samples::new(100));
    ///
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::new(512))?;
    /// assert_eq!(transport.deadline(), Some(Frame::new(612)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn set_latency(&mut self, latency: Samples) {
        self.latency = latency;
    }

    /// Ends the commands due at or before `rendered`, the frames the graph has rendered.
    ///
    /// Read [`finished`](Self::finished) after each call. It allocates, so do not call it on the
    /// audio thread.
    ///
    /// # Examples
    ///
    /// A Play at the next bar, two seconds in at 120 beats a minute:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, CommandResult, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let play = transport.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
    ///
    /// transport.advance(Frame::new(48_000));
    /// assert!(transport.finished().is_empty()); // still waiting
    ///
    /// transport.advance(Frame::new(96_000));
    /// assert_eq!(transport.finished()[0].id, play);
    /// let applied = CommandResult::Applied { frame: Frame::new(96_000) };
    /// assert_eq!(transport.finished()[0].result, applied);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn advance(&mut self, rendered: Frame) {
        if let Some(transport) = self.machine.advance(rendered) {
            self.published.publish(transport.clone());
        }
    }

    /// Returns the commands that ended in the last [`advance`](Self::advance), in the order they
    /// ended.
    ///
    /// See [`advance`](Self::advance) for an example.
    #[must_use]
    pub fn finished(&self) -> &[FinishedCommand] {
        self.machine.finished()
    }

    /// Returns how many commands wait.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.machine.pending()
    }

    /// Returns the frame of the next command that waits, or `None` if none waits for a frame.
    ///
    /// Use it to know when to call [`advance`](Self::advance). See
    /// [`set_latency`](Self::set_latency) for an example.
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.machine.deadline()
    }

    /// Returns where the song is on `frame`: the beat, the bar, the tempo and whether it plays.
    ///
    /// # Examples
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
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// assert_eq!(transport.position_at(Frame::new(48_000)).beat, Beat::new(2.0));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn position_at(&self, frame: Frame) -> Position {
        self.machine.transport().at(frame).position_at(frame)
    }

    /// Returns the transport in force at the last [`advance`](Self::advance), with the changes
    /// queued after it.
    ///
    /// Use it to read what a [`Position`] does not say, such as the loop or the tempo map.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::Transport;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// assert!(transport.transport().loop_region().is_none());
    /// ```
    #[must_use]
    pub fn transport(&self) -> &Transport {
        self.machine.transport()
    }
}

impl fmt::Debug for TransportPublisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportPublisher")
            .field("machine", &self.machine)
            .field("latency", &self.latency)
            .finish_non_exhaustive()
    }
}

/// A transport your program publishes, to read only.
///
/// A node that needs the transport both on your program's thread and in its processor, such as a
/// clip, takes this. Make one from a [`TransportPublisher`] or from an `arc_lend`
/// [`Publisher`]. A host's transport is not one: see [`TransportSource`].
///
/// # Examples
///
/// ```
/// use arc_lend::Publisher;
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// use tutti_nodes_control::PublishedTransport;
/// use tutti_timeline::Transport;
///
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let block = Samples::new(512);
/// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
/// let publisher = Publisher::new(start);
/// let published = PublishedTransport::from(&publisher);
/// assert_eq!(published.current().sample_rate(), SampleRate::HZ_48000);
/// ```
#[derive(Clone, Debug)]
pub struct PublishedTransport(Publisher<Transport>);

impl PublishedTransport {
    /// Returns the transport published last.
    ///
    /// It takes a lock, so do not call it on the audio thread. See [`PublishedTransport`] for an
    /// example.
    #[must_use]
    pub fn current(&self) -> Arc<Transport> {
        self.0.current()
    }

    /// Returns a processor's side.
    ///
    /// For a node's `prepare`, since it allocates. The graph frees the old transports later.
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
    /// use tutti_nodes_control::TransportPublisher;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let transport = TransportPublisher::new(start);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = transport.published().reader(&mut cx);
    /// assert_eq!(reader.lend().sample_rate(), SampleRate::HZ_48000);
    /// ```
    pub fn reader(&self, cx: &mut PrepareContext<'_>) -> Reader<Transport> {
        cx.reader(&self.0)
    }
}

impl From<&TransportPublisher> for TransportSource {
    fn from(transport: &TransportPublisher) -> Self {
        transport.source()
    }
}

impl From<Publisher<Transport>> for PublishedTransport {
    fn from(publisher: Publisher<Transport>) -> Self {
        Self(publisher)
    }
}

impl From<&Publisher<Transport>> for PublishedTransport {
    fn from(publisher: &Publisher<Transport>) -> Self {
        Self(publisher.clone())
    }
}

impl From<&TransportPublisher> for PublishedTransport {
    fn from(transport: &TransportPublisher) -> Self {
        transport.published()
    }
}

impl From<&Self> for PublishedTransport {
    fn from(published: &Self) -> Self {
        published.clone()
    }
}
