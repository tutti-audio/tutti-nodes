//! What the node does in a block.

use std::ops::Range;
use std::time::Duration;

use arrayvec::ArrayVec;
use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_graph_node::{
    AudioInput, AudioOutput, EventOutput, EventWriter, Io, MAX_PORTS_PER_KIND, Processor,
};
use tutti_nodes_control::{Choice, Grid, Published, SyncedTransport};
use tutti_plugin::web_time::Instant;
use tutti_plugin::{Output, Transport as PluginTransport};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_slot::SlotReceiver;
use tutti_timeline::Machine;
use tutti_units::{Frame, Losses, Samples, Tail};

use crate::controls::PluginCounters;
use crate::events_in::EventsIn;
use crate::events_out::EventsOut;
use crate::hosted::{Block, BlockLost, Hosted};
use crate::param::{GRID, ParamControl};
use crate::rest::{BlockSeen, Rest};
use crate::song::transport_at;

/// The processor of a [`PluginNode`](crate::PluginNode).
#[derive(Debug)]
pub(crate) struct PluginBlock<P> {
    pub(crate) plugin: SlotReceiver<P>,
    pub(crate) node: NodeBlock,
    pub(crate) playing: PlayingPlugin,
    pub(crate) tail: Published<Tail>,
}

/// What a block takes of its node: its ports, and what it reads through them.
#[derive(Debug)]
pub(crate) struct NodeBlock {
    pub(crate) limit: Duration,
    pub(crate) audio_inputs: Box<[AudioInput]>,
    pub(crate) audio_outputs: Box<[AudioOutput]>,
    pub(crate) params: Vec<ParamControl>,
    pub(crate) transport: SyncedTransport,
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
    /// What the plugin was last told of the transport.
    pub(crate) told: PluginTransport,
    /// Where the next block starts at the earliest. The graph's own frame goes back when its
    /// latency falls, and a plugin's steady time never does.
    pub(crate) steady_time: Frame,
    pub(crate) rest: Rest,
    pub(crate) counters: PluginCounters,
    pub(crate) seen: Seen,
}

/// The counts as they were last read.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    blocks: Losses,
    input: Losses,
    output: Losses,
    unsupported: Losses,
}

impl PlayingPlugin {
    fn count<F: Float>(&mut self, plugin: &impl Hosted<F>) {
        let counts = plugin.counts();
        let input = counts.input_events_lost + counts.input_params_lost + self.events_in.losses();
        let output = counts.output_lost + self.events_out.losses();
        let (counters, seen) = (&self.counters, &mut self.seen);
        add(&counters.blocks_lost, counts.blocks_lost, &mut seen.blocks);
        add(&counters.input_lost, input, &mut seen.input);
        add(&counters.output_lost, output, &mut seen.output);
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
    /// Cuts the block of `frames` frames at `start` where the transport changes. `told` is what the
    /// plugin was last told of the transport.
    fn calls(
        &mut self,
        told: &mut PluginTransport,
        start: Frame,
        frames: Samples,
    ) -> ArrayVec<Call, MAX_CALLS> {
        let recording = self.recording.value();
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
        let events = self.events_in.push(plugin, io, &span, place);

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
            input_silent: !sound && !events,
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
        span: &Range<usize>,
    ) {
        self.events_in.push(plugin, io, span, |_| Samples::ZERO);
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
    ) {
        let start = io.output_frame();
        let silent = |&port: &AudioInput| io.audio_input_is_silent(port);
        let sound = !node.audio_inputs.iter().all(silent);
        node.params.iter_mut().for_each(ParamControl::begin_block);
        let mut deadline = None;
        let (mut idle, mut lost) = (false, false);
        for call in calls {
            if lost {
                // It has something to do: what was put off.
                self.put_off(plugin, io, &call.span);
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
    }
}

/// Whether every sample is zero.
fn is_silent<F: Float>(planes: &PlanesMut<'_, F>) -> bool {
    planes
        .iter()
        .all(|plane| plane.iter().all(|&x| x == F::ZERO))
}

impl<F: Float, P: Hosted<F>> Processor<F> for PluginBlock<P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        // The transport and the tail are read every block, with the processor here or not.
        let start = io.output_frame();
        let calls = self
            .node
            .calls(&mut self.playing.told, start, io.block_frames());
        self.playing
            .rest
            .set_tail(self.tail.read(start, |&tail| tail));
        let Some(plugin) = self.plugin.receive(|_| {}, |_, _| {}) else {
            for &port in &self.node.audio_outputs {
                io.silence_audio_output(port);
            }
            return;
        };
        self.playing.process(&mut self.node, plugin, calls, io);
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        for &port in &self.node.audio_outputs {
            io.silence_audio_output(port);
        }
        self.playing.events_out.release_all(io);
    }

    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        self.playing.events_out.release(port, events);
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.node.transport.wakes(first, frames)
            || self.tail.written()
            || self.plugin.get_mut().is_some_and(P::has_pending)
    }
}
