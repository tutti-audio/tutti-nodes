//! The song's transport as your program changes it and the synced nodes read it.

use core::fmt;
use std::sync::Arc;

use arc_lend::{Publisher, Reader};
use tutti_graph_node::PrepareContext;
use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_rt_lock::Mutex;
use tutti_timeline::{
    Command, CommandError, CommandId, FinishedCommand, Machine, Position, Transport, WaitingCommand,
};
use tutti_units::{Frame, Samples};

use crate::TransportSource;
use crate::transport_source::Source;

/// How long the past is kept unless [`Machine::set_history_length`] says otherwise, in seconds:
/// longer than any sound card is behind.
const HISTORY_SECONDS: usize = 60;

/// Who is told that the song was changed. Clones share the list.
#[derive(Clone, Debug, Default)]
pub(crate) struct TransportNotifiers(Arc<Mutex<Vec<Notifier>>>);

impl TransportNotifiers {
    pub(crate) fn add(&self, notifier: Notifier) {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        if !notifier.is_closed() {
            notifiers.push(notifier);
        }
    }

    fn notify(&self) {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        notifiers.iter().for_each(Notifier::notify);
    }
}

/// A latency that replaces the present one once a later block has been rendered.
#[derive(Clone, Copy, Debug)]
struct LowerLatency {
    latency: Samples,
    /// The first frame that was not rendered or being rendered when the graph was committed.
    after: Frame,
}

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
/// A node with latency after it computes frames before they are heard. Commit each change of the
/// graph through [`change_latency`](Self::change_latency), and every command takes effect late
/// enough for every node.
///
/// # Where the song is
///
/// [`position_at`](Self::position_at) answers for a frame that is being heard now, which may be
/// long after it was rendered: the last 60 seconds are kept.
pub struct TransportPublisher {
    machine: Machine,
    /// Holds what `machine.transport()` returned at the last change.
    published: Publisher<Transport>,
    /// The latency added to commands now.
    latency: Samples,
    lower_latency: Option<LowerLatency>,
    notifiers: TransportNotifiers,
}

impl TransportPublisher {
    /// Creates a publisher that starts at `transport`, with no latency and nothing queued.
    ///
    /// Changes queued in `transport` are dropped, as by [`Machine::new`]. The last 60 seconds of
    /// what played are kept, for [`position_at`](Self::position_at); change that with
    /// [`update`](Self::update) and [`Machine::set_history_length`].
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn new(transport: Transport) -> Self {
        let history = transport.sample_rate().get() as usize * HISTORY_SECONDS;
        let mut machine = Machine::new(transport);
        machine.set_history_length(Samples::new(history));
        let published = Publisher::new(machine.transport().clone());
        Self {
            machine,
            published,
            latency: Samples::ZERO,
            lower_latency: None,
            notifiers: TransportNotifiers::default(),
        }
    }

    /// Returns what a node takes that follows this transport.
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource(Source::Published {
            publisher: self.published.clone(),
            notifiers: self.notifiers.clone(),
        })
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
        PublishedTransport {
            publisher: self.published.clone(),
            notifiers: self.notifiers.clone(),
        }
    }

    /// Has `notifier` notified after each change of the song that your program makes.
    ///
    /// A node that reads the transport through [`PublishedTransport::reader`] or a
    /// [`SyncedTransport`](crate::SyncedTransport) needs no call: its background work is told. Use
    /// this for work of your own. A notifier is forgotten once it is
    /// [closed](Notifier::is_closed).
    ///
    /// # Examples
    ///
    /// Work added to a queue by hand, such as reading what the song needs next:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::Transport;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.notifier();
    /// transport.add_change_notifier(notifier);
    /// ```
    pub fn add_change_notifier(&mut self, notifier: Notifier) {
        self.notifiers.add(notifier);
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
        self.drop_old_latency(reachable);
        let queued = self.machine.command(command, reachable + self.latency)?;
        if let Some(transport) = queued.transport {
            self.published.publish(transport.clone());
            self.notifiers.notify();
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
        self.drop_old_latency(reachable);
        let cancelled = self.machine.cancel_if(reachable + self.latency, predicate);
        if let Some(transport) = cancelled.transport {
            self.published.publish(transport.clone());
            self.notifiers.notify();
        }
        cancelled.commands
    }

    /// Returns the latency added to the frame of each command.
    ///
    /// See [`change_latency`](Self::change_latency) for an example.
    #[must_use]
    pub fn latency(&self) -> Samples {
        self.latency
    }

    /// Commits a change of the graph whose latency is `latency` afterwards.
    ///
    /// Commit every change of the graph through this call. A node with latency after it computes
    /// frames before they are heard, so each command must take effect that much later. `commit`
    /// sends the change to the renderer, and `reachable` returns the first frame that no node has
    /// rendered or is rendering. It is called again after `commit`.
    ///
    /// The longer of the old and the new latency counts until a block of the new graph has been
    /// rendered. The publisher sees that from the frames later calls give it. Commands that wait
    /// for an earlier frame than a longer latency allows are moved there, so that a song does not
    /// start with its first beat missing.
    ///
    /// # Errors
    ///
    /// Returns what `commit` returns. The latency then stays as it was, once a block has been
    /// rendered; commands that were moved stay moved.
    ///
    /// # Examples
    ///
    /// A play that waits is moved behind the latency of the new graph:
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
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    ///
    /// // `commit` stands for `graph.commit()`.
    /// let commit = || Ok::<(), std::convert::Infallible>(());
    /// let committed = transport.change_latency(Samples::new(600), || Frame::ZERO, commit);
    /// assert!(committed.is_ok());
    /// assert_eq!(transport.latency(), Samples::new(600));
    /// assert_eq!(transport.deadline(), Some(Frame::new(600)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn change_latency<T, E>(
        &mut self,
        latency: Samples,
        mut reachable: impl FnMut() -> Frame,
        commit: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let before = self.lower_latency.map_or(self.latency, |lower| lower.latency);
        // Before the commit: a block that runs the new graph may be rendered as soon as it is
        // sent.
        if latency > self.latency {
            self.latency = latency;
            if let Some(transport) = self.machine.postpone(reachable() + latency) {
                self.published.publish(transport.clone());
                self.notifiers.notify();
            }
        }
        let committed = commit();
        let in_force = if committed.is_ok() { latency } else { before };
        self.lower_latency = (in_force < self.latency).then(|| LowerLatency {
            latency: in_force,
            after: reachable(),
        });
        committed
    }

    /// Takes the lower latency once a block that began after its commit has been rendered.
    fn drop_old_latency(&mut self, rendered: Frame) {
        if let Some(lower) = self.lower_latency
            && rendered > lower.after
        {
            self.latency = lower.latency;
            self.lower_latency = None;
        }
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
        self.drop_old_latency(rendered);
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
    /// [`change_latency`](Self::change_latency) for an example.
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.machine.deadline()
    }

    /// Returns where the song was, is or will be on `frame`, or `None` if `frame` is older than
    /// the past that is kept.
    ///
    /// As [`Machine::position_at`].
    ///
    /// # Examples
    ///
    /// What is heard half a second behind, after the song has jumped:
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
    /// let seek = Command::Seek { to: Beat::new(64.0), at: At::NextBlock };
    /// transport.command(seek, Frame::new(48_000))?;
    /// transport.advance(Frame::new(48_000));
    ///
    /// let heard = transport.position_at(Frame::new(24_000)).map(|position| position.beat);
    /// assert_eq!(heard, Some(Beat::new(1.0)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn position_at(&self, frame: Frame) -> Option<Position> {
        self.machine.position_at(frame)
    }

    /// Returns the machine, to read what is queued and what played.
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
    /// assert_eq!(transport.machine().history_length(), Samples::new(2_880_000));
    /// ```
    #[must_use]
    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    /// Calls `change` with the machine and the first frame a command can reach, and hands what it
    /// changed to the nodes.
    ///
    /// `reachable` is as for [`command`](Self::command): `change` gets it with the latency added.
    /// Use it for what a [`Machine`] does and this type has no method for.
    ///
    /// # Examples
    ///
    /// Take back the commands that would undo a stop, then give the stop:
    ///
    /// ```
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_nodes_control::TransportPublisher;
    /// use tutti_timeline::{At, Command, StopMode, Transport};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// transport.command(Command::Play { at: At::NextBar }, Frame::ZERO)?;
    ///
    /// let stop = Command::Stop { at: At::NextBlock, mode: StopMode::Stop };
    /// let taken_back = transport.update(Frame::ZERO, |machine, from| {
    ///     let cancelled = machine.cancel_undoing_if(&stop, from, |_, _| true);
    ///     let taken_back = cancelled.commands.len();
    ///     machine.command(stop, from).map(|_| taken_back)
    /// })?;
    /// assert_eq!(taken_back, 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn update<R>(
        &mut self,
        reachable: Frame,
        change: impl FnOnce(&mut Machine, Frame) -> R,
    ) -> R {
        self.drop_old_latency(reachable);
        let result = change(&mut self.machine, reachable + self.latency);
        if *self.published.current() != *self.machine.transport() {
            self.published.publish(self.machine.transport().clone());
            self.notifiers.notify();
        }
        result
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
pub struct PublishedTransport {
    publisher: Publisher<Transport>,
    notifiers: TransportNotifiers,
}

impl PublishedTransport {
    /// Returns the transport published last.
    ///
    /// It takes a lock, so do not call it on the audio thread. See [`PublishedTransport`] for an
    /// example.
    #[must_use]
    pub fn current(&self) -> Arc<Transport> {
        self.publisher.current()
    }

    /// Has `notifier` notified after each change of the song that your program makes through the
    /// [`TransportPublisher`] this is from.
    ///
    /// [`reader`](Self::reader) does this for the node being prepared, so call this only for work
    /// that does not use it. One made from a bare [`Publisher`] notifies nothing. See
    /// [`TransportPublisher::add_change_notifier`] for an example.
    pub fn add_change_notifier(&self, notifier: Notifier) {
        self.notifiers.add(notifier);
    }

    /// Returns a processor's side.
    ///
    /// For a node's `prepare`, since it allocates. The graph frees the old transports later. The
    /// node's background work is notified after each change of the song.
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
        self.notifiers.add(cx.notifier());
        cx.reader(&self.publisher)
    }
}

impl From<&TransportPublisher> for TransportSource {
    fn from(transport: &TransportPublisher) -> Self {
        transport.source()
    }
}

impl From<Publisher<Transport>> for PublishedTransport {
    fn from(publisher: Publisher<Transport>) -> Self {
        Self {
            publisher,
            notifiers: TransportNotifiers::default(),
        }
    }
}

impl From<&Publisher<Transport>> for PublishedTransport {
    fn from(publisher: &Publisher<Transport>) -> Self {
        publisher.clone().into()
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
