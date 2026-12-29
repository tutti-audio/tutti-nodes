//! What the node does in a block.

use std::any::Any;
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use arrayvec::ArrayVec;
use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_graph_controls::{Choice, Grid, Ports, PublishedValueReader};
use tutti_graph_node::NodeKey;
use tutti_graph_node::{
    AudioInput, AudioOutput, EventInput, EventOutput, EventWriter, FixedRate, Io,
    MAX_PORTS_PER_KIND, Processor,
};
use tutti_graph_transport::SyncedTransport;
use tutti_plugin::web_time::Instant;
use tutti_plugin::{Output, ParamChange, ParamModulation, Transport as PluginTransport};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_seqlock::Generation;
use tutti_timeline::Machine;
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{Bipolar, Frame, Losses, Normalized, Samples, Semitones, Tail};

use crate::events_in::{EventsIn, KeptEvents};
use crate::events_out::{EventsOut, Note, release_all, release_wire};
use crate::hosted::{Block, BlockLost, Hosted};
use crate::losses::LossCounters;
use crate::param::{GRID_FRAMES, ParamControl};
use crate::params::WriteRoute;
use crate::rest::{FinishedBlock, Rest};
use crate::shared_plugin::{Absence, ActivatedPlugin, LentPlugin, SharedPlugin};
use crate::song::transport_at;

/// The processor of a [`PluginNode`](crate::PluginNode).
#[derive(Debug)]
pub(crate) struct PluginBlock<P> {
    pub(crate) shared: Arc<SharedPlugin<P>>,
    /// This node's number among those of its plugin.
    pub(crate) node_number: u64,
    /// The shape of the plugin this node was made for.
    pub(crate) ports_and_latency_version: u32,
    pub(crate) node: NodeBlock,
    pub(crate) tail: PublishedValueReader<Tail>,
    /// The parameters this node has control inputs for, as indices of their cells, in the order of
    /// [`NodeBlock::params`].
    pub(crate) controlled_cells: Box<[usize]>,
    /// The notes this node has sounding on its wires, as of its last block: what it releases where
    /// it cannot have the plugin.
    pub(crate) sounding_notes: Vec<Note>,
    /// The events of the blocks in which it could not reach the plugin.
    pub(crate) kept_events: KeptEvents,
    /// The graph renders offline: a block may wait for the plugin.
    pub(crate) is_offline: bool,
    /// It is counted among the plugin's live nodes.
    pub(crate) is_counted: bool,
    /// The values given to the plugin in this block, to give again if the block is refused.
    pub(crate) written_indices: Vec<usize>,
    /// It has run the plugin since it last lost the right to.
    pub(crate) has_run_plugin: bool,
    /// The key of the node in its graph.
    pub(crate) key: Option<NodeKey>,
    /// The app has been told that this node is silent beside another.
    pub(crate) is_told_silenced: bool,
    /// Keeps the plugin open while this processor is there. Dropped after [`Drop::drop`] here.
    pub(crate) _plugin_keep_alive: Option<Arc<dyn Any + Send + Sync>>,
}

/// What a block takes of its node: its ports, and what it reads through them.
#[derive(Debug)]
pub(crate) struct NodeBlock {
    pub(crate) limit: Duration,
    pub(crate) audio_inputs: Box<[AudioInput]>,
    pub(crate) audio_outputs: Box<[AudioOutput]>,
    pub(crate) event_inputs: Box<[EventInput]>,
    pub(crate) event_outputs: Box<[EventOutput]>,
    pub(crate) params: Vec<ParamControl>,
    pub(crate) transport: SyncedTransport,
    /// What the plugin was last told of the transport.
    pub(crate) told: PluginTransport,
    /// Whether the host records.
    pub(crate) recording: Choice<bool>,
}

/// What a block takes of its plugin, but for the processor: what goes on from one block to the
/// next, whichever node runs it.
#[derive(Debug)]
pub(crate) struct PlayingPlugin {
    pub(crate) events_in: EventsIn,
    pub(crate) events_out: EventsOut,
    pub(crate) output: Output,
    /// Where the next block starts at the earliest. The graph's own frame goes back when its
    /// latency falls, and a plugin's steady time never does.
    pub(crate) steady_time: Frame,
    pub(crate) rest: Rest,
    pub(crate) counters: LossCounters,
    pub(crate) counted_losses: CountedLosses,
}

impl PlayingPlugin {
    /// What goes on of a plugin activated as `description` says, with nothing played yet.
    pub(crate) fn new(
        description: &ActivatedPlugin,
        groups: GroupsSpanned,
        bend_range: Semitones,
        counters: LossCounters,
    ) -> Self {
        let ActivatedPlugin {
            format,
            activation,
            accepts,
            setup,
            ..
        } = description;
        // The handles of a node's event ports are their places among those of their kind, which
        // every node of one activation declares alike.
        let mut ports = Ports::new();
        let notes = usize::try_from(setup.capacity.notes.get()).unwrap_or(usize::MAX);
        let events_in = EventsIn::new(
            &mut ports,
            accepts,
            groups,
            bend_range,
            notes,
            setup.sample_rate,
        );
        let rate = FixedRate::MAX;
        let event_outputs: Box<[EventOutput]> = (0..activation.ports().event_outputs.len())
            .map(|_| ports.event_output(rate))
            .collect();
        let has_audio_input = activation.layout().inputs().iter().flatten().count() > 0;
        let has_event_output = !event_outputs.is_empty();
        Self {
            events_in,
            events_out: EventsOut::new(event_outputs, &setup.capacity),
            output: Output::new(&setup.capacity),
            steady_time: Frame::ZERO,
            rest: Rest::new(
                *format,
                has_audio_input,
                has_event_output,
                activation.tail(),
            ),
            counters,
            counted_losses: CountedLosses::default(),
        }
    }
}

/// The counts as they were last read: those of the processor, which begin again with each
/// activation, apart from those made here.
#[derive(Debug, Default)]
pub(crate) struct CountedLosses {
    blocks: Losses,
    input: Losses,
    output: Losses,
    own_input: Losses,
    own_output: Losses,
    unsupported: Losses,
}

impl PlayingPlugin {
    /// Takes note that the plugin was deactivated and activated again: the notes it sent are
    /// over, and its processor counts from nothing. It is the same plugin, which may still have
    /// the keys down that it was sent: its next block ends them.
    pub(crate) fn forget_after_restart(&mut self) {
        self.events_out.end_notes();
        self.events_in.forget_deferred();
        let counted = &mut self.counted_losses;
        counted.blocks = Losses::ZERO;
        counted.input = Losses::ZERO;
        counted.output = Losses::ZERO;
    }

    /// Takes note of what was counted here before, by inputs taken over from another.
    pub(crate) fn forget_counted_inputs(&mut self) {
        self.counted_losses.own_input = self.events_in.losses();
        self.counted_losses.unsupported = self.events_in.unsupported();
    }

    fn count<F: Float>(&mut self, plugin: &impl Hosted<F>) {
        let counts = plugin.counts();
        let lost_input = counts.input_events_lost + counts.input_params_lost;
        let input = lost_input.saturating_sub(self.events_in.deferred());
        let (counters, seen) = (&self.counters, &mut self.counted_losses);
        add(&counters.blocks, counts.blocks_lost, &mut seen.blocks);
        add(&counters.input, input, &mut seen.input);
        add(
            &counters.input,
            self.events_in.losses(),
            &mut seen.own_input,
        );
        add(&counters.output, counts.output_lost, &mut seen.output);
        let own_output = self.events_out.losses();
        add(&counters.output, own_output, &mut seen.own_output);
        let unsupported = self.events_in.unsupported();
        add(&counters.unsupported, unsupported, &mut seen.unsupported);
    }
}

/// Adds what `now` counts past `seen` to `counter`.
fn add(counter: &SharedCounterWriter<Losses>, now: Losses, seen: &mut Losses) {
    if now != *seen {
        counter.add(now.saturating_sub(*seen));
        *seen = now;
    }
}

/// How long an offline block sleeps before it looks for the plugin again.
const OFFLINE_RETRY: Duration = Duration::from_micros(50);

/// The most calls of the plugin a block is cut into: one before the queued changes of a transport
/// and one from each.
const MAX_CALLS: usize = Machine::CAPACITY + 1;

/// A stretch of a block with one transport, which is one call of the plugin.
struct Call {
    /// The frames in the block.
    span: Range<usize>,
    transport: PluginTransport,
}

impl NodeBlock {
    /// Cuts the block of `frames` frames at `start` where the transport changes.
    fn calls(&mut self, start: Frame, frames: Samples) -> ArrayVec<Call, MAX_CALLS> {
        let recording = self.recording.value();
        let told = &mut self.told;
        self.transport
            .read(start..start + frames, |song| match song {
                Some(song) => {
                    let offset = |frame: Frame| (frame.get() - start.get()) as usize;
                    let spans = song.spans(start..start + frames);
                    spans
                        .map(|(span, song)| {
                            *told = transport_at(song, span.start, recording);
                            Call {
                                span: offset(span.start)..offset(span.end),
                                transport: *told,
                            }
                        })
                        .collect()
                }
                // No transport to follow: the plugin keeps the last place and tempo, stopped.
                None => {
                    let transport = PluginTransport {
                        playing: false,
                        recording,
                        ..*told
                    };
                    let span = 0..frames.get();
                    [Call { span, transport }].into_iter().collect()
                }
            })
    }
}

impl PlayingPlugin {
    /// Calls the plugin for one stretch of the block at `start`, and returns whether it may rest
    /// after it. `sound` says that there is sound at an audio input. A call that gave no block sets
    /// `lost`.
    #[expect(clippy::too_many_arguments, reason = "the parts of one call")]
    fn call<F: Float>(
        &mut self,
        node: &mut NodeBlock,
        plugin: &mut impl Hosted<F>,
        io: &mut Io<'_, '_, F>,
        start: Frame,
        call: Call,
        sound: bool,
        deadline: &mut Option<Instant>,
        lost: &mut bool,
    ) -> bool {
        let Call { span, transport } = call;
        if self.events_in.give_waiting_events(plugin) {
            self.events_out.end_notes();
        }
        let frames = Samples::new(span.len());
        let first = start + Samples::new(span.start);
        let steady_time = self.steady_time.max(first);
        self.steady_time = steady_time + frames;
        let place = |at: Samples| Samples::new(at.get() - span.start);
        let events = self.events_in.push(plugin, io, start, &span, place);

        let (inputs, mut outputs) = io.audio();
        for cell in Grid::new(GRID_FRAMES).cells(first, frames) {
            let at = cell.range.start;
            for param in &mut node.params {
                if cell.on_grid || param.is_unsent() {
                    param.push(plugin, &inputs, span.start + at, Samples::new(at));
                }
            }
        }
        // The control inputs come after the plugin's own.
        let plugin_inputs = inputs.iter().take(node.audio_inputs.len());
        let audio_in: ArrayVec<Planes<'_, F>, MAX_PORTS_PER_KIND> = plugin_inputs
            .map(|(_, planes)| planes.slice(span.clone()))
            .collect();
        let mut whole: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> =
            outputs.iter_mut().map(|(_, planes)| planes).collect();
        let mut audio_out: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> = whole
            .iter_mut()
            .map(|planes| planes.slice_mut(span.clone()))
            .collect();
        let block = Block {
            frames,
            steady_time,
            transport,
            limit: node.limit,
            deadline,
        };
        let ran = plugin.run(block, &audio_in, &mut audio_out, &mut self.output);
        if ran.is_err() {
            audio_out.iter_mut().for_each(PlanesMut::silence);
        }
        let output_silent = audio_out.iter().all(is_silent);
        drop(audio_out);
        drop(whole);

        *lost = ran.is_err();
        if ran == Err(BlockLost::Refused) {
            self.events_in.clear();
            node.params.iter_mut().for_each(ParamControl::forget);
            self.events_out.end_notes();
        }
        let sent = self
            .events_out
            .write(&self.output, io, Samples::new(span.start));
        self.rest.count_block(FinishedBlock {
            status: ran.ok(),
            frames,
            // Kept awake while an input may go silent.
            input_silent: !sound && !events && !self.events_in.is_awaiting_input(),
            output_silent: output_silent && !sent,
            has_notes: self.events_in.has_notes()
                || self.events_in.has_waiting_events()
                || self.events_out.has_notes(),
            playing: transport.playing,
        })
    }

    /// Leaves the frames `span` of the block silent, in place of a call of a plugin that gave
    /// nothing for the one before. Their events go to the plugin at the start of the next block,
    /// and what a control input does by then.
    fn put_off<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        io: &mut Io<'_, '_, F>,
        start: Frame,
        span: &Range<usize>,
    ) {
        self.events_in
            .push(plugin, io, start, span, |_| Samples::ZERO);
        let (_, mut outputs) = io.audio();
        for (_, mut planes) in outputs.iter_mut() {
            planes.slice_mut(span.clone()).silence();
        }
    }

    /// Runs one block of `plugin` for `node`: the calls of the plugin that `calls` cuts it into,
    /// what goes out, and whether it may rest.
    fn process<F: Float>(
        &mut self,
        node: &mut NodeBlock,
        plugin: &mut impl Hosted<F>,
        calls: ArrayVec<Call, MAX_CALLS>,
        io: &mut Io<'_, '_, F>,
    ) -> bool {
        let start = io.output_frame();
        let silent = |&port: &AudioInput| io.audio_input_is_silent(port);
        let sound = !node.audio_inputs.iter().all(silent);
        node.params.iter_mut().for_each(ParamControl::begin_block);
        let mut deadline = None;
        let (mut idle, mut lost) = (false, false);
        for call in calls {
            if lost {
                // It has something to do: what was put off.
                self.put_off(plugin, io, start, &call.span);
            } else {
                let deadline = &mut deadline;
                idle = self.call(node, plugin, io, start, call, sound, deadline, &mut lost);
            }
        }
        for &port in &node.audio_outputs {
            if is_silent(&io.audio_output(port)) {
                io.silence_audio_output(port);
            }
        }
        self.count(plugin);
        if idle {
            io.report_idle();
        }
        !lost
    }
}

/// Whether every sample is zero.
fn is_silent<F: Float>(planes: &PlanesMut<'_, F>) -> bool {
    planes
        .iter()
        .all(|plane| plane.iter().all(|&x| x == F::ZERO))
}

impl<P> PluginBlock<P> {
    fn silence<F: Float>(&self, io: &mut Io<'_, '_, F>) {
        for &port in &self.node.audio_outputs {
            io.silence_audio_output(port);
        }
    }

    /// Releases on the node's wires the notes it sent, in a block in which it cannot have the
    /// plugin.
    fn release_sounding_notes<F: Float>(&mut self, io: &mut Io<'_, '_, F>) {
        // Those that found no room stay, for the next block.
        release_all(
            &mut self.sounding_notes,
            &self.node.event_outputs,
            Samples::ZERO,
            io,
        );
    }

    /// Keeps the events of a block in which the plugin is out of reach for a moment.
    fn keep_events<F: Float>(&mut self, io: &Io<'_, '_, F>) {
        let lost = self.kept_events.keep_block(&self.node.event_inputs, io);
        if lost > 0 {
            self.shared.counters.input.add(Losses::lost(lost));
        }
    }

    /// Forgets the events kept for a plugin this node will not give them to, and counts them.
    fn drop_kept_events(&mut self) {
        let dropped = self.kept_events.len();
        if dropped > 0 {
            self.shared.counters.input.add(Losses::lost(dropped));
        }
        self.kept_events.clear();
    }

    /// Returns the lent plugin, or `None` where something else has it. An offline block waits for
    /// it, and for a flush or a restore to give the processor back.
    fn borrow_plugin<'a>(
        &self,
        shared: &'a SharedPlugin<P>,
    ) -> Option<MutexGuard<'a, LentPlugin<P>>> {
        loop {
            match shared.lent_plugin.try_lock() {
                Some(lent)
                    if !self.is_offline
                        || lent.processor.is_some()
                        || !matches!(lent.absence, Absence::Flushing | Absence::Restoring) =>
                {
                    return Some(lent);
                }
                None if !self.is_offline => return None,
                // Not `lock`, which a debug build refuses on a thread that renders.
                _ => std::thread::sleep(OFFLINE_RETRY),
            }
        }
    }

    /// Counts the node out of the plugin's live ones, once.
    fn leave_live_nodes(&mut self) {
        if std::mem::take(&mut self.is_counted)
            && self
                .shared
                .rights
                .remove_node(self.ports_and_latency_version)
        {
            // Nobody plays it: what was written waits for its work from here.
            self.shared.notify_work();
        }
    }

    /// Takes the plugin over from another node: what that one's control inputs did to it is
    /// undone.
    fn take_over_plugin<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        lent: &mut LastNodeRecord<'_>,
    ) {
        let cells = &self.shared.cells;
        for &index in lent.controlled.iter() {
            if !self.controlled_cells.contains(&index) {
                let none = ParamModulation {
                    id: cells.parameters[index].id,
                    amount: Bipolar::default(),
                };
                plugin.modulation(Timed::new(Samples::ZERO, none));
                if lent.refused_values.len() < lent.refused_values.capacity() {
                    cells.give_back(index);
                    lent.refused_values.push(index);
                }
            }
        }
        lent.controlled.clear();
        let room = lent.controlled.capacity();
        lent.controlled
            .extend(self.controlled_cells.iter().copied().take(room));
        *lent.last_node = self.node_number;
    }

    /// Gives the plugin the values the app wrote.
    fn push_written_values<F: Float>(
        &mut self,
        plugin: &mut impl Hosted<F>,
        refused_values: &mut Vec<usize>,
    ) {
        let cells = &self.shared.cells;
        self.written_indices.clear();
        let writes = if self.is_offline {
            loop {
                match cells.writes.try_lock() {
                    Some(writes) => break Some(writes),
                    None => std::thread::sleep(OFFLINE_RETRY),
                }
            }
        } else {
            cells.writes.try_lock()
        };
        let Some(mut writes) = writes else {
            return;
        };
        // A restore replaces the values: those written meanwhile come after it. Looked at under
        // the lock, which the restore takes after it says so.
        if self.shared.is_restoring.load(Ordering::Acquire) {
            return;
        }
        for index in refused_values.drain(..) {
            cells.give_again(&mut writes, index);
        }
        let (controlled, params) = (&self.controlled_cells, &mut self.node.params);
        let written_indices = &mut self.written_indices;
        writes.drain(|index, value| {
            let parameter = &cells.parameters[index];
            if let Some(at) = controlled.iter().position(|&of| of == index) {
                // Its control input gives it, with the signal.
                params[at].is_written = true;
                return true;
            }
            let change = ParamChange {
                id: parameter.id,
                value: Normalized::clamped(value),
            };
            let taken = match parameter.write_route {
                WriteRoute::IntoBlock => plugin.param(Timed::new(Samples::ZERO, change)),
                WriteRoute::ByController => plugin.set(change),
                WriteRoute::NotTaken => true,
            };
            if taken {
                cells.take_into_block(index);
            }
            if taken && written_indices.len() < written_indices.capacity() {
                written_indices.push(index);
            }
            taken
        });
    }

    /// One block of the plugin, or silence.
    fn run_block<F: Float>(&mut self, io: &mut Io<'_, '_, F>)
    where
        P: Hosted<F>,
    {
        // The transport and the tail are read every block, with the plugin here or not.
        let start = io.output_frame();
        let calls = self.node.calls(start, io.block_frames());
        let tail = self.tail.read(start, |&tail| tail);
        // LastNodeRecord apart from `self`, whose other parts the block writes.
        let shared = Arc::clone(&self.shared);
        let is_gone = shared.is_closed.load(Ordering::Acquire)
            || shared.ports_and_latency_version.load(Ordering::Acquire)
                != self.ports_and_latency_version;
        if is_gone {
            self.drop_kept_events();
            self.release_sounding_notes(io);
            return self.silence(io);
        }
        if !shared.rights.has_right(self.node_number) {
            // Another node plays the plugin. A graph renders a node it has replaced no more, so
            // this one is beside that one: here, or in another graph.
            shared.counters.silenced_blocks.add(Losses::lost(1));
            if !std::mem::replace(&mut self.is_told_silenced, true) {
                shared.silenced.push(self.key);
                shared.notify_work();
            }
            // The notes this one sent it get no note-off from
            // here again.
            if std::mem::take(&mut self.has_run_plugin) {
                shared
                    .must_release_sounding_notes
                    .store(true, Ordering::Release);
            }
            self.drop_kept_events();
            self.release_sounding_notes(io);
            return self.silence(io);
        }
        let Some(mut lent) = self.borrow_plugin(&shared) else {
            // Taken for a moment: its events wait for the next block.
            self.keep_events(io);
            shared.counters.blocks.add(Losses::lost(1));
            return self.silence(io);
        };
        // Looked at again under the lock: a plugin that changed meanwhile is another one.
        if shared.ports_and_latency_version.load(Ordering::Acquire)
            != self.ports_and_latency_version
        {
            drop(lent);
            self.drop_kept_events();
            self.release_sounding_notes(io);
            return self.silence(io);
        }
        // What the node before this one had of its last block, the block just before this one.
        if !lent.handed_over.is_empty() {
            if lent.handed_over_to == start && self.kept_events.is_empty() {
                std::mem::swap(&mut self.kept_events, &mut lent.handed_over);
            } else {
                let lost = lent.handed_over.len();
                shared.counters.input.add(Losses::lost(lost));
                lent.handed_over.clear();
            }
        }
        let LentPlugin {
            processor,
            absence,
            refused_values,
            playing,
            last_node,
            controlled,
            running,
            ..
        } = &mut *lent;
        let Some(plugin) = processor.as_mut() else {
            if *absence != Absence::Ended {
                // The app is told of an ended server as such.
                shared.counters.blocks.add(Losses::lost(1));
            }
            match absence {
                // A flush is over before long, and the plugin's notes go on.
                Absence::Flushing | Absence::Restoring => self.keep_events(io),
                // It restarts: its notes end here, once.
                Absence::Restarting => {
                    self.keep_events(io);
                    self.release_sounding_notes(io);
                    playing.events_out.forget();
                }
                Absence::Ended => {
                    self.drop_kept_events();
                    self.release_sounding_notes(io);
                    playing.events_out.forget();
                }
            }
            return self.silence(io);
        };
        if *last_node != self.node_number {
            let mut borrowed = LastNodeRecord {
                last_node,
                controlled,
                refused_values: &mut *refused_values,
            };
            self.take_over_plugin(plugin, &mut borrowed);
        }
        self.has_run_plugin = true;
        shared.is_node_woken.store(false, Ordering::Release);
        if shared
            .must_release_sounding_notes
            .swap(false, Ordering::AcqRel)
        {
            playing.events_in.release(plugin, Samples::ZERO);
        }
        if !self.kept_events.is_empty() {
            playing
                .events_in
                .replay_events(plugin, &self.kept_events, start);
            // A note-off may be among what there was no room for.
            if self.kept_events.has_overflowed {
                playing.events_in.release(plugin, Samples::ZERO);
            }
            self.kept_events.clear();
        }
        self.push_written_values(plugin, refused_values);
        playing.rest.set_tail(tail);
        let has_run_plugin = playing.process(&mut self.node, plugin, calls, io);
        self.sounding_notes.clear();
        let room = self.sounding_notes.capacity();
        self.sounding_notes
            .extend(playing.events_out.sounding().iter().copied().take(room));
        running.set(shared.generation(), start);
        if has_run_plugin {
            for &index in &self.written_indices {
                shared.cells.leave_block(index);
            }
        } else {
            // The plugin may not have what a refused block had: give it again.
            let room = refused_values.capacity() - refused_values.len();
            for &index in self.written_indices.iter().take(room) {
                if shared.cells.refuse(index) {
                    refused_values.push(index);
                }
            }
        }
        let has_sent = !self.written_indices.is_empty();
        drop(lent);
        shared.blocks_run.fetch_add(1, Ordering::Release);
        if has_sent {
            shared.notify_work();
        }
    }
}

/// What a node changes of a lent plugin as it takes it over.
struct LastNodeRecord<'a> {
    last_node: &'a mut u64,
    controlled: &'a mut Vec<usize>,
    refused_values: &'a mut Vec<usize>,
}

impl<F: Float, P: Hosted<F>> Processor<F> for PluginBlock<P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.run_block(io);
    }

    /// The node is removed: the notes on its wires end here, and those sounding in the plugin in
    /// the plugin's next block, whichever node runs it.
    ///
    /// The graph takes a commit that removes a node one block late, so what is sent right after
    /// the commit comes here, over the old wires. A node that takes the plugin over in the next
    /// block gives it those events.
    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        self.leave_live_nodes();
        // With no node left to hand them to, the events of this block are not read.
        let has_successor =
            self.shared.rights.has_any_node() && self.shared.rights.has_right(self.node_number);
        if has_successor {
            self.keep_events(io);
        }
        // A note-off among them may not come.
        let has_kept_events = !self.kept_events.is_empty();
        if has_successor
            && has_kept_events
            && let Some(mut lent) = self.shared.lent_plugin.try_lock()
        {
            // Swapped, as nothing is allocated or freed here.
            std::mem::swap(&mut lent.handed_over, &mut self.kept_events);
            lent.handed_over_to = io.output_frame() + io.block_frames();
        }
        self.drop_kept_events();
        self.silence(io);
        self.release_sounding_notes(io);
        if let Some(mut lent) = self.shared.lent_plugin.try_lock()
            && lent.last_node == self.node_number
        {
            lent.playing.events_out.forget();
        }
        if self.shared.rights.give_up_right(self.node_number)
            && (std::mem::take(&mut self.has_run_plugin) || has_kept_events)
        {
            self.shared
                .must_release_sounding_notes
                .store(true, Ordering::Release);
        }
    }

    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        release_wire(
            &mut self.sounding_notes,
            &self.node.event_outputs,
            port,
            events,
        );
    }

    fn adopted(&mut self, _: Generation) {
        self.shared.rights.take_right(self.node_number);
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        if self.node.transport.wakes(first, frames)
            || self.tail.has_new_value()
            || !self.kept_events.is_empty()
        {
            return true;
        }
        let shared = &self.shared;
        let is_gone = shared.is_closed.load(Ordering::Acquire)
            || shared.ports_and_latency_version.load(Ordering::Acquire)
                != self.ports_and_latency_version;
        if is_gone || !shared.rights.has_right(self.node_number) {
            return !self.sounding_notes.is_empty();
        }
        (shared.cells.has_writes() && !shared.is_restoring.load(Ordering::Acquire))
            || shared.is_node_woken.load(Ordering::Acquire)
            || shared.lent_plugin.try_lock().is_some_and(|mut lent| {
                lent.playing.events_in.has_waiting_events()
                    || lent.last_node != self.node_number
                    || lent.processor.as_mut().is_some_and(P::has_pending)
            })
    }
}

impl<P> Drop for PluginBlock<P> {
    /// A node dropped without a final call, as with its whole graph, leaves notes sounding in the
    /// plugin. Off the audio thread.
    fn drop(&mut self) {
        self.leave_live_nodes();
        let has_kept_events = !self.kept_events.is_empty();
        self.drop_kept_events();
        if self.shared.rights.give_up_right(self.node_number)
            && (self.has_run_plugin || has_kept_events)
        {
            self.shared
                .must_release_sounding_notes
                .store(true, Ordering::Release);
        }
    }
}
