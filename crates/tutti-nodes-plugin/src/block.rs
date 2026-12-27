//! What the node does in a block.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use arrayvec::ArrayVec;
use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_graph_node::{
    AudioInput, AudioOutput, EventOutput, EventWriter, FixedRate, Io, MAX_PORTS_PER_KIND, Processor,
};
use tutti_nodes_control::{Choice, Grid, Ports, Published, SyncedTransport};
use tutti_param::Stamp;
use tutti_plugin::web_time::Instant;
use tutti_plugin::{Output, ParamChange, ParamModulation, Transport as PluginTransport};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_seqlock::Generation;
use tutti_timeline::Machine;
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{Bipolar, Frame, Losses, Normalized, Samples, Semitones, Tail};

use crate::events_in::EventsIn;
use crate::events_out::{EventsOut, Note, release_all, release_wire};
use crate::hosted::{Block, BlockLost, Hosted};
use crate::losses::LossCounters;
use crate::param::{GRID, ParamControl};
use crate::params::WriteRoute;
use crate::rest::{BlockSeen, Rest};
use crate::shared_plugin::{ActivatedPlugin, LentPlugin, SharedPlugin};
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
    pub(crate) tail: Published<Tail>,
    /// The parameters this node has control inputs for, as indices of their cells, in the order of
    /// [`NodeBlock::params`].
    pub(crate) controlled_cells: Box<[usize]>,
    /// The notes this node has sounding on its wires, as of its last block: what it releases where
    /// it cannot have the plugin.
    pub(crate) sounding_notes: Vec<Note>,
    /// The values given to the plugin in this block, to give again if the block is refused.
    pub(crate) written_indices: Vec<usize>,
    /// It has run the plugin since it last lost the right to.
    pub(crate) has_run_plugin: bool,
}

/// What a block takes of its node: its ports, and what it reads through them.
#[derive(Debug)]
pub(crate) struct NodeBlock {
    pub(crate) limit: Duration,
    pub(crate) audio_inputs: Box<[AudioInput]>,
    pub(crate) audio_outputs: Box<[AudioOutput]>,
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

/// The counts as they were last read.
#[derive(Debug, Default)]
pub(crate) struct CountedLosses {
    blocks: Losses,
    input: Losses,
    output: Losses,
    unsupported: Losses,
}

impl PlayingPlugin {
    /// Takes note that the plugin was deactivated and activated again: it holds no note, and its
    /// processor counts from nothing.
    pub(crate) fn forget_after_restart(&mut self) {
        self.events_in.clear();
        self.events_out.end_notes();
        self.counted_losses = CountedLosses::default();
    }

    fn count<F: Float>(&mut self, plugin: &impl Hosted<F>) {
        let counts = plugin.counts();
        let input = counts.input_events_lost + counts.input_params_lost + self.events_in.losses();
        let output = counts.output_lost + self.events_out.losses();
        let (counters, seen) = (&self.counters, &mut self.counted_losses);
        add(&counters.blocks, counts.blocks_lost, &mut seen.blocks);
        add(&counters.input, input, &mut seen.input);
        add(&counters.output, output, &mut seen.output);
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
        let frames = Samples::new(span.len());
        let first = start + Samples::new(span.start);
        let steady_time = self.steady_time.max(first);
        self.steady_time = steady_time + frames;
        let place = |at: Samples| Samples::new(at.get() - span.start);
        let events = self.events_in.push(plugin, io, start, &span, place);

        let (inputs, mut outputs) = io.audio();
        for cell in Grid::new(GRID).cells(first, frames) {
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
        self.rest.count_block(BlockSeen {
            status: ran.ok(),
            frames,
            // Kept awake while an input may go silent.
            input_silent: !sound && !events && !self.events_in.is_awaiting_input(),
            output_silent: output_silent && !sent,
            has_notes: self.events_in.has_notes() || self.events_out.has_notes(),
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
                if let Some(mut reader) = cells.write_reader.try_lock() {
                    reader.writes.resend(index);
                }
            }
        }
        lent.controlled.clear();
        let room = lent.controlled.capacity();
        lent.controlled
            .extend(self.controlled_cells.iter().copied().take(room));
        *lent.last_node = self.node_number;
    }

    /// Gives the plugin the values the app wrote, and returns the stamp after them.
    fn push_written_values<F: Float>(&mut self, plugin: &mut impl Hosted<F>) -> Option<Stamp> {
        let cells = &self.shared.cells;
        self.written_indices.clear();
        // A restore replaces the values: those written meanwhile come after it.
        if self.shared.is_restoring.load(Ordering::Acquire) {
            return None;
        }
        let mut reader = cells.write_reader.try_lock()?;
        let (controlled, params) = (&self.controlled_cells, &mut self.node.params);
        let written_indices = &mut self.written_indices;
        reader.writes.drain(|index, value| {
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
            if taken && written_indices.len() < written_indices.capacity() {
                written_indices.push(index);
            }
            taken
        });
        Some(reader.writes.stamp())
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
            self.release_sounding_notes(io);
            return self.silence(io);
        }
        if !shared.has_right(self.node_number) {
            // Another node plays the plugin. The notes this one sent it get no note-off from
            // here again.
            if std::mem::take(&mut self.has_run_plugin) {
                shared
                    .must_release_sounding_notes
                    .store(true, Ordering::Release);
            }
            self.release_sounding_notes(io);
            return self.silence(io);
        }
        let Some(mut lent) = shared.lent_plugin.try_lock() else {
            // Taken for a moment, to restart it or to give it values.
            shared.counters.blocks.add(Losses::lost(1));
            return self.silence(io);
        };
        let LentPlugin {
            processor,
            playing,
            last_node,
            controlled,
            running,
        } = &mut *lent;
        let Some(plugin) = processor.as_mut() else {
            // The plugin restarts, or its server ended: its notes end here, once.
            self.release_sounding_notes(io);
            playing.events_out.forget();
            return self.silence(io);
        };
        if *last_node != self.node_number {
            let mut borrowed = LastNodeRecord {
                last_node,
                controlled,
            };
            self.take_over_plugin(plugin, &mut borrowed);
        }
        self.has_run_plugin = true;
        shared.is_woken.store(false, Ordering::Release);
        if shared
            .must_release_sounding_notes
            .swap(false, Ordering::AcqRel)
        {
            playing.events_in.release(plugin, Samples::ZERO);
        }
        let stamp = self.push_written_values(plugin);
        playing.rest.set_tail(tail);
        let has_run_plugin = playing.process(&mut self.node, plugin, calls, io);
        self.sounding_notes.clear();
        let room = self.sounding_notes.capacity();
        self.sounding_notes
            .extend(playing.events_out.sounding().iter().copied().take(room));
        running.set(shared.generation(), start);
        drop(lent);
        shared.blocks_run.fetch_add(1, Ordering::Release);
        match stamp {
            // The plugin may not have what a refused block had: give it again.
            _ if !has_run_plugin => {
                if let Some(mut reader) = shared.cells.write_reader.try_lock() {
                    for &index in &self.written_indices {
                        reader.writes.resend(index);
                    }
                }
            }
            Some(stamp) if !self.written_indices.is_empty() => {
                if let Some(mut reader) = shared.cells.write_reader.try_lock() {
                    reader.sent_stamp = stamp;
                }
                shared.notify_work();
            }
            _ => {}
        }
    }
}

/// What a node changes of a lent plugin as it takes it over.
struct LastNodeRecord<'a> {
    last_node: &'a mut u64,
    controlled: &'a mut Vec<usize>,
}

impl<F: Float, P: Hosted<F>> Processor<F> for PluginBlock<P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.run_block(io);
    }

    /// The node is removed: the notes on its wires end here, and those sounding in the plugin in
    /// the plugin's next block, whichever node runs it.
    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        self.silence(io);
        self.release_sounding_notes(io);
        if let Some(mut lent) = self.shared.lent_plugin.try_lock()
            && lent.last_node == self.node_number
        {
            lent.playing.events_out.forget();
        }
        if self.shared.give_up_right(self.node_number) && std::mem::take(&mut self.has_run_plugin) {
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
        self.shared.take_right(self.node_number);
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        if self.node.transport.wakes(first, frames) || self.tail.written() {
            return true;
        }
        let shared = &self.shared;
        let is_gone = shared.is_closed.load(Ordering::Acquire)
            || shared.ports_and_latency_version.load(Ordering::Acquire)
                != self.ports_and_latency_version;
        if is_gone || !shared.has_right(self.node_number) {
            return !self.sounding_notes.is_empty();
        }
        (shared.cells.has_writes() && !shared.is_restoring.load(Ordering::Acquire))
            || shared.is_woken.load(Ordering::Acquire)
            || shared.lent_plugin.try_lock().is_some_and(|mut lent| {
                lent.last_node != self.node_number
                    || lent.processor.as_mut().is_some_and(P::has_pending)
            })
    }
}

impl<P> Drop for PluginBlock<P> {
    /// A node dropped without a final call, as with its whole graph, leaves notes sounding in the
    /// plugin. Off the audio thread.
    fn drop(&mut self) {
        if self.shared.give_up_right(self.node_number) && self.has_run_plugin {
            self.shared
                .must_release_sounding_notes
                .store(true, Ordering::Release);
        }
    }
}
