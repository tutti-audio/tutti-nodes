//! The song's transport as your program changes it and the synced nodes read it.

use core::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use arc_lend::Publisher;
use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_rt_lock::Mutex;
use tutti_timeline::{
    Command, CommandError, CommandId, FinishedCommand, Machine, Playback, Position, Transport,
    WaitingCommand,
};
use tutti_units::{Frame, Samples};

use crate::TransportSource;
use crate::notifier_list::NotifierList;
use crate::transport_source::{TransportOrigin, count_locates};

/// How long the past is kept unless [`Machine::set_history_length`] says otherwise, in seconds:
/// longer than any sound card is behind.
const DEFAULT_HISTORY_SECONDS: usize = 60;

/// The blocks that the renderer may render after a commit before the first of the new graph,
/// counted from the frame `reachable` returns after the commit.
/// [`change_latency`](TransportPublisher::change_latency) names them.
const BLOCKS_UNTIL_NEW_GRAPH: usize = 3;

/// The latency of a committed graph, and the first frame that it is sure to compute.
#[derive(Clone, Copy, Debug)]
struct CommittedLatency {
    latency: Samples,
    new_graph_from: Frame,
}

/// Latencies lower than the present one, which replace it as their frames are rendered.
///
/// Two are kept, however many graphs are committed, and a commit does not move the frame of the
/// first, so that a lower latency counts in the end also while commits go on.
#[derive(Clone, Copy, Debug)]
struct PendingLatencyDrop {
    /// Counts once its frame has been rendered. It is the longest latency of the graphs committed
    /// from the one that set the frame on, as any of those may run then.
    next: CommittedLatency,
    /// That of the graph committed last.
    last: CommittedLatency,
    /// The frame `reachable` returned after the last commit. A frame rendered since is taken to
    /// be of its graph.
    committed_at: Frame,
    /// How far ahead the nodes that run are taken to have computed until then: what they had
    /// before the last commit if no frame was rendered during it, as they cannot have taken it,
    /// and its own latency otherwise.
    computed_ahead: Samples,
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
/// graph through [`change_latency`](Self::change_latency). A command given afterwards through
/// [`command`](Self::command) then takes effect late enough for every node, also for those of a
/// graph that the renderer has yet to take. A longer latency moves waiting ones too, as
/// `change_latency` says.
///
/// # Where the song is
///
/// [`position_at`](Self::position_at) answers for a frame that is being heard now, which may be
/// long after it was rendered: the last 60 seconds are kept.
pub struct TransportPublisher {
    machine: Machine,
    /// Holds what `machine.transport()` returned at the last change.
    publisher: Publisher<Transport>,
    /// The latency added to commands now.
    latency: Samples,
    pending_latency_drop: Option<PendingLatencyDrop>,
    /// No command is given an earlier frame than this, which never goes back: it is that of the
    /// command given before, so that none overtakes it, after a commit the frame the new graph
    /// is sure to compute, plus its latency, and the last frame given to the machine.
    no_command_before: Frame,
    notifiers: NotifierList,
    /// As in [`TransportOrigin::Published`].
    held_back_locates: Arc<Mutex<u64>>,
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
        let history = transport.sample_rate().get() as usize * DEFAULT_HISTORY_SECONDS;
        // The machine gives no command a frame before this one.
        let no_command_before = match transport.playback() {
            Playback::Stopped { .. } => Frame::ZERO,
            Playback::Playing { since, .. } => since,
        };
        let mut machine = Machine::new(transport);
        machine.set_history_length(Samples::new(history));
        let publisher = Publisher::new(machine.transport().clone());
        Self {
            machine,
            publisher,
            latency: Samples::ZERO,
            pending_latency_drop: None,
            no_command_before,
            notifiers: NotifierList::default(),
            held_back_locates: Arc::default(),
        }
    }

    /// Returns what a node takes that follows this transport.
    ///
    /// See [`TransportPublisher`] for an example.
    #[must_use]
    pub fn source(&self) -> TransportSource {
        TransportSource(TransportOrigin::Published {
            publisher: self.publisher.clone(),
            notifiers: self.notifiers.clone(),
            held_back_locates: Arc::clone(&self.held_back_locates),
        })
    }

    /// Has `notifier` notified after each change of the song that your program makes.
    ///
    /// A node that reads the transport through a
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
    /// Nor does it take effect before the earliest frame that a command given earlier could, so
    /// commands for the next block take effect in the order given, whatever the latency and
    /// `reachable` did in between.
    ///
    /// After a [`change_latency`](Self::change_latency), a command also takes effect no earlier
    /// than the latency after the frame from which the new graph is sure to compute, so that a
    /// node new in that graph misses nothing of the song. That frame is three of the largest blocks
    /// after the one `reachable` returned after the commit, and a commit that lowered the latency
    /// counts the longer one here. So right after a commit
    /// [`At::NextBlock`](tutti_timeline::At::NextBlock) is up to three blocks later than it would
    /// be. A bar or grid line before that earliest frame is passed over for the next one. A
    /// frame before it, or a beat that the song reaches before it, is too early: the command takes
    /// effect as soon as it can and counts as late, or, for a beat in a loop, when the loop comes
    /// round to it again.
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
        let first_frame = self.earliest_command_frame(reachable);
        self.apply_latency_drop(reachable);
        let id = self.machine.command(command, first_frame)?.id;
        self.no_command_before = first_frame;
        self.publish_if_changed();
        Ok(id)
    }

    /// Returns the first frame on which a command given now takes effect: the frame of a
    /// [command](Self::command) for [`At::NextBlock`](tutti_timeline::At::NextBlock) given with
    /// the same `reachable`. A command for any other [`At`](tutti_timeline::At) takes effect no
    /// earlier.
    ///
    /// Use it to read the song as a command given now would find it, such as the tempo after the
    /// commands that wait for that frame.
    ///
    /// Before the first block, give [`Frame::ZERO`], as `command` does then. With a transport that
    /// starts stopped the answer is the [latency](Self::latency), unless something was given a
    /// later frame, and a commit made then adds no blocks. While nothing renders, such as without
    /// a sound card, `reachable` stands still and so does the answer, until the next
    /// [commit](Self::change_latency).
    ///
    /// A later call never returns an earlier frame, as long as no method of the publisher is given
    /// an earlier `reachable` than before. A command that waits can still be moved later, by a
    /// commit of a longer latency.
    ///
    /// The answer does not know of an [`advance`](Machine::advance) of the machine itself, inside
    /// [`update`](Self::update).
    ///
    /// # Examples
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
    /// let slow = TempoMap::constant(Bpm::new(60.0).unwrap());
    /// let command = Command::Tempo { map: slow.clone(), at: At::NextBlock };
    /// transport.command(command, Frame::new(1_024))?;
    ///
    /// // The tempo given is in the song at the frame a command given now would reach.
    /// let frame = transport.earliest_command_frame(Frame::new(1_024));
    /// assert_eq!(*transport.machine().transport().at(frame).tempo_map(), slow);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn earliest_command_frame(&self, reachable: Frame) -> Frame {
        let (latency, _) = self.latency_once_rendered(reachable);
        (reachable + latency).max(self.no_command_before)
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
        self.apply_latency_drop(reachable);
        let commands = self
            .machine
            .cancel_if(reachable + self.latency, predicate)
            .commands;
        self.publish_if_changed();
        commands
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
    /// rendered or is rendering.
    ///
    /// `reachable` is a function because the publisher cannot count the renderer's frames itself,
    /// and needs the frame at two moments: before `commit`, to move the commands, and after it,
    /// to know which blocks may still be the old graph's. A frame you read beforehand could be
    /// stale by then, so read the renderer's count inside it.
    ///
    /// `latency` is that of the graph as edited, before the commit: with `tutti-graph`,
    /// `graph.topology().timing().alignment()`. `Graph::output_latency` still says that of the
    /// last commit.
    ///
    /// The renderer may render its first block of the new graph up to three blocks after the
    /// frame `reachable` returns after `commit`. At worst it is then just taking the graph
    /// committed before, and still has to render:
    ///
    /// 1. a last block of the graph it had, if the one it is taking removes a node with a last
    ///    call, or a wire whose events have to be released;
    /// 2. the first block of the graph it is taking;
    /// 3. a last block of that graph, if the new one removes such a node or wire.
    ///
    /// The publisher takes the block to be the [largest](Transport::max_block) of its transport,
    /// so give the transport the largest block of the renderer. A command given after the commit
    /// waits for those blocks too; see [`command`](Self::command).
    ///
    /// No block is added when `reachable` returns 0 after `commit`: before the first block there
    /// is no graph before the new one. `reachable` is 0 only until a block has begun. A
    /// renderer's count of the frames it has rendered, such as `frames_rendered()`, stays 0 until
    /// its first block ends, so with that as `reachable` a commit during the first block adds
    /// none, and a node new in that graph may then miss the start of a song.
    ///
    /// The longer of the old and the new latency counts until a block of the new graph is sure to
    /// have been rendered. The publisher sees that from the frames later calls give it. It keeps
    /// two such frames at most: while commits go on, a lower latency counts once the frame of an
    /// earlier one and then that of a later one have been rendered.
    ///
    /// When the new latency is longer than the present graph's, every command that no node can have
    /// computed yet is kept from the nodes while `commit` runs, and then takes effect no earlier
    /// than the frame `reachable` returns after it, plus those three blocks, plus the new latency.
    /// So a song does not start with its first beat missing, however long `commit` takes. A command
    /// that takes effect sooner than that stays where it is, whether or not
    /// [`advance`](Self::advance) has passed it.
    ///
    /// The publisher cannot tell which graph the renderer runs. After a lower latency it takes it
    /// that the frames rendered since the commit, or during it, are of the new graph, though the
    /// renderer may take that graph up to three blocks later. When a longer latency is committed
    /// within those blocks, a command that a node has computed may then be moved later. To keep
    /// clear of it, render three blocks between lowering the latency and raising it.
    ///
    /// # Errors
    ///
    /// Returns what `commit` returns. The latency then stays as it was, and so do the commands
    /// that wait, except one whose frame was rendered while `commit` ran: it takes effect as
    /// soon as it can, which right after an earlier commit is once that graph is sure to compute.
    ///
    /// # Panics
    ///
    /// If `commit` panics, the commands kept from the nodes are given back to them and the panic
    /// goes on. The graph may or may not have changed by then, so the longer of the two latencies
    /// counts, until a later call here succeeds, and commands wait for the new graph as after a
    /// commit that succeeded.
    ///
    /// If `reachable` panics after `commit` has returned, the latency of a change that was made
    /// is counted all the same, but the commands kept from the nodes go back to the frames they
    /// had, which may now be too early for them, and later commands do not wait for the new
    /// graph.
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
        let reachable_before = reachable();
        self.apply_latency_drop(reachable_before);
        let max_block = self.machine.transport().max_block();
        // The latency of the graph committed last. The one that counts may still be longer.
        let graph_latency = self
            .pending_latency_drop
            .map_or(self.latency, |pending| pending.last.latency);
        // Before the commit: a block that runs the new graph may be rendered as soon as it is
        // sent, and nothing that waits may start in a frame that graph has passed. The nodes that
        // run have computed up to their own latency: what an older graph computed further ahead
        // is not heard.
        let computed_ahead = self.pending_latency_drop.map_or(self.latency, |pending| {
            if reachable_before > pending.committed_at {
                pending.last.latency
            } else {
                pending.computed_ahead
            }
        });
        let held_commands =
            (latency > graph_latency).then(|| self.machine.hold(reachable_before + computed_ahead));
        if let Some(held_commands) = &held_commands
            && *self.publisher.current() != *held_commands.transport()
        {
            let mut held_back_locates = self.held_back_locates.lock();
            *held_back_locates = count_locates(&self.publisher.current()).get();
            self.publisher.publish(held_commands.transport().clone());
            // Unlocked first: who is notified may ask at once.
            drop(held_back_locates);
            self.notifiers.notify();
        }
        // Caught so that a panic too gives the nodes the commands back; it goes on below.
        let commit_result = panic::catch_unwind(AssertUnwindSafe(commit));
        // Counted before `reachable` is asked again, which may panic. A commit that panicked
        // may or may not have changed the graph: the longer latency is safe for both.
        let may_have_changed = match &commit_result {
            Ok(result) => result.is_ok(),
            Err(_) => latency > graph_latency,
        };
        let pending = may_have_changed
            .then(|| self.pending_latency_drop.take())
            .flatten();
        if may_have_changed {
            self.latency = self.latency.max(latency);
        }
        let reachable_after = reachable();
        // Before the first frame there is no graph before the new one.
        let frames_until_taken = if reachable_after == Frame::ZERO {
            Samples::ZERO
        } else {
            Samples::new(max_block.get() * BLOCKS_UNTIL_NEW_GRAPH)
        };
        let new_graph_from = reachable_after + frames_until_taken;
        if let Ok(Ok(_)) = &commit_result {
            let last = CommittedLatency {
                latency,
                new_graph_from,
            };
            let next = pending.map_or(last, |pending| CommittedLatency {
                latency: pending.next.latency.max(latency),
                ..pending.next
            });
            let computed_ahead = if reachable_after == reachable_before {
                computed_ahead
            } else {
                latency
            };
            self.pending_latency_drop = (latency < self.latency).then_some(PendingLatencyDrop {
                next,
                last,
                committed_at: reachable_after,
                computed_ahead,
            });
        }
        // A commit that panicked may have sent the graph.
        let computes_from = if matches!(commit_result, Ok(Err(_))) {
            reachable_after
        } else {
            new_graph_from
        };
        self.no_command_before = (computes_from + self.latency).max(self.no_command_before);
        let released_commands =
            held_commands.map(|held_commands| held_commands.release(self.no_command_before));
        if released_commands.is_some() {
            self.publish_if_changed();
        }
        commit_result.unwrap_or_else(|panic| panic::resume_unwind(panic))
    }

    /// Hands the machine's transport to the nodes, if it is not the one they have. None of the
    /// commands kept from them is missing from it.
    fn publish_if_changed(&mut self) {
        let is_changed = *self.publisher.current() != *self.machine.transport();
        if is_changed {
            self.publisher.publish(self.machine.transport().clone());
        }
        let held_back_locates = std::mem::take(&mut *self.held_back_locates.lock());
        // After both: who is notified may ask at once.
        if is_changed || held_back_locates > 0 {
            self.notifiers.notify();
        }
    }

    /// Takes each lower latency whose frame has been rendered.
    fn apply_latency_drop(&mut self, rendered: Frame) {
        (self.latency, self.pending_latency_drop) = self.latency_once_rendered(rendered);
    }

    /// Returns the latency that counts once `rendered` frames are, and the lower ones still to
    /// come then.
    fn latency_once_rendered(&self, rendered: Frame) -> (Samples, Option<PendingLatencyDrop>) {
        let (mut latency, mut pending_drop) = (self.latency, self.pending_latency_drop);
        while let Some(pending) = pending_drop
            && rendered > pending.next.new_graph_from
        {
            latency = pending.next.latency;
            pending_drop = (pending.last.latency < latency).then_some(PendingLatencyDrop {
                next: pending.last,
                ..pending
            });
        }
        (latency, pending_drop)
    }

    /// Ends the commands that took effect in the frames the graph has rendered: the first
    /// `rendered` of them, so those due before frame `rendered`.
    ///
    /// A command due on frame `rendered` itself still waits: nothing has computed it, and a
    /// longer latency may yet [move it](Self::change_latency).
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
    /// // Frame 96000 is the next to be rendered.
    /// transport.advance(Frame::new(96_000));
    /// assert!(transport.finished().is_empty());
    ///
    /// transport.advance(Frame::new(96_512));
    /// assert_eq!(transport.finished()[0].id, play);
    /// let applied = CommandResult::Applied { frame: Frame::new(96_000) };
    /// assert_eq!(transport.finished()[0].result, applied);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn advance(&mut self, rendered: Frame) {
        self.apply_latency_drop(rendered);
        // The machine ends what is due on the frame it is given, or before.
        let Some(last) = rendered.get().checked_sub(1) else {
            return;
        };
        self.machine.advance(Frame::new(last));
        // The machine gives no command a frame before this one.
        self.no_command_before = self.no_command_before.max(Frame::new(last));
        // Also if a panic in `change_latency` left the nodes without the commands it kept.
        self.publish_if_changed();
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
    /// Use it to know when to call [`advance`](Self::advance): once that frame has been
    /// rendered, so with a count past it. `advance(deadline)` itself ends nothing due there. See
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
    /// The frame is that sum alone: it is not moved for a graph that the renderer has yet to take,
    /// nor for the commands given earlier. So a command given here may take effect before a node
    /// new in that graph computes, and before one given earlier through
    /// [`command`](Self::command): give commands through that. One given through it afterwards
    /// takes effect no earlier than the frame handed out here.
    ///
    /// The nodes are given the transport, and their background work is notified, only if
    /// `change` left the machine with another transport than before.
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
    /// let later = At::Frame(Frame::new(48_000));
    /// transport.command(Command::Play { at: later }, Frame::ZERO)?;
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
        self.apply_latency_drop(reachable);
        let from = reachable + self.latency;
        // `change` may give a command: none given later through `command` is to overtake it.
        self.no_command_before = self.no_command_before.max(from);
        let result = change(&mut self.machine, from);
        self.publish_if_changed();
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

impl From<&TransportPublisher> for TransportSource {
    fn from(transport: &TransportPublisher) -> Self {
        transport.source()
    }
}
