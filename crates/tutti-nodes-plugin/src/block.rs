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
    pub(crate) limit: Duration,
    pub(crate) audio_inputs: Box<[AudioInput]>,
    pub(crate) audio_outputs: Box<[AudioOutput]>,
    pub(crate) params: Vec<ParamControl>,
    pub(crate) events_in: EventsIn,
    pub(crate) events_out: EventsOut,
    pub(crate) output: Output,
    pub(crate) transport: SyncedTransport,
    /// What the plugin was last told of the transport.
    pub(crate) told: PluginTransport,
    /// Whether the host records.
    pub(crate) recording: Choice<bool>,
    pub(crate) notices: Published<Tail>,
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

impl<P> PluginBlock<P> {
    fn count<F: Float>(&mut self)
    where
        P: Hosted<F>,
    {
        let Some(plugin) = self.plugin.get_mut() else {
            return;
        };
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

impl<P> PluginBlock<P> {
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

    /// Calls the plugin for one stretch of the block at `start`, and returns whether it may rest
    /// after it. `sound` says that there is sound at an audio input. A call that gave no block sets
    /// `lost`.
    fn call<F: Float>(
        &mut self,
        io: &mut Io<'_, '_, F>,
        start: Frame,
        call: Call,
        sound: bool,
        deadline: &mut Option<Instant>,
        lost: &mut bool,
    ) -> bool
    where
        P: Hosted<F>,
    {
        let Call { span, transport } = call;
        let frames = Samples::new(span.len());
        let first = start + Samples::new(span.start);
        let steady_time = self.steady_time.max(first);
        self.steady_time = steady_time + frames;
        let Some(plugin) = self.plugin.get_mut() else {
            return false;
        };
        let place = |at: Samples| Samples::new(at.get() - span.start);
        let events = self.events_in.push(plugin, io, &span, place);

        let (inputs, mut outputs) = io.audio();
        for cell in Grid::new(GRID).cells(first, frames) {
            let at = cell.range.start;
            for param in &mut self.params {
                if cell.on_grid || param.is_unsent() {
                    param.push(plugin, &inputs, span.start + at, Samples::new(at));
                }
            }
        }
        // The control inputs come after the plugin's own.
        let plugin_inputs = inputs.iter().take(self.audio_inputs.len());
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
            limit: self.limit,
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
            self.params.iter_mut().for_each(ParamControl::forget);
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
}

impl<P> PluginBlock<P> {
    /// Leaves the frames `span` of the block silent, in place of a call of a plugin that gave
    /// nothing for the one before. Their events go to the plugin at the start of the next block,
    /// and what a control input does by then.
    fn put_off<F: Float>(&mut self, io: &mut Io<'_, '_, F>, span: &Range<usize>)
    where
        P: Hosted<F>,
    {
        if let Some(plugin) = self.plugin.get_mut() {
            self.events_in.push(plugin, io, span, |_| Samples::ZERO);
        }
        let (_, mut outputs) = io.audio();
        for (_, mut planes) in outputs.iter_mut() {
            planes.slice_mut(span.clone()).silence();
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
        let start = io.output_frame();
        let calls = self.calls(start, io.block_frames());
        self.rest.set_tail(self.notices.read(start, |&tail| tail));
        let silent = |&port: &AudioInput| io.audio_input_is_silent(port);
        let sound = !self.audio_inputs.iter().all(silent);
        if self.plugin.receive(|_| {}, |_, _| {}).is_none() {
            for &port in &self.audio_outputs {
                io.silence_audio_output(port);
            }
            return;
        }
        self.params.iter_mut().for_each(ParamControl::begin_block);
        let mut deadline = None;
        let (mut idle, mut lost) = (false, false);
        for call in calls {
            if lost {
                // It has something to do: what was put off.
                self.put_off(io, &call.span);
            } else {
                idle = self.call(io, start, call, sound, &mut deadline, &mut lost);
            }
        }
        for &port in &self.audio_outputs {
            if is_silent(&io.audio_output(port)) {
                io.silence_audio_output(port);
            }
        }
        self.count();
        if idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        for &port in &self.audio_outputs {
            io.silence_audio_output(port);
        }
        self.events_out.release_all(io);
    }

    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        self.events_out.release(port, events);
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames)
            || self.notices.written()
            || self.plugin.get_mut().is_some_and(P::has_pending)
    }
}
