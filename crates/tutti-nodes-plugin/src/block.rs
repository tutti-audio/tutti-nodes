//! What the node does in a block.

use std::time::Duration;

use arrayvec::ArrayVec;
use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_graph_node::{
    AudioInput, AudioOutput, EventOutput, EventWriter, Io, MAX_PORTS_PER_KIND, Processor,
};
use tutti_nodes_control::{Grid, Published, Setting, SyncedTransport};
use tutti_plugin::{Output, Transport as PluginTransport};
use tutti_rt_metrics::SharedCounter;
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Frame, Losses, Samples, Tail};

use crate::controls::PluginReadings;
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
    pub(crate) recording: Setting<bool>,
    pub(crate) notices: Published<Tail>,
    /// Where the next block starts at the earliest. The graph's own frame goes back when its latency falls, and a
    /// plugin's steady time never does.
    pub(crate) steady_time: Frame,
    pub(crate) rest: Rest,
    pub(crate) readings: PluginReadings,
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
        let input =
            counts.input_events_dropped + counts.input_params_dropped + self.events_in.lost();
        let output = counts.output_lost + self.events_out.refused();
        let (readings, seen) = (&self.readings, &mut self.seen);
        add(&readings.blocks_lost, counts.blocks_lost, &mut seen.blocks);
        add(&readings.input_lost, input, &mut seen.input);
        add(&readings.output_lost, output, &mut seen.output);
        let unsupported = self.events_in.unsupported();
        add(&readings.unsupported, unsupported, &mut seen.unsupported);
    }
}

/// Adds what `now` counts past `seen` to `counter`.
fn add(counter: &SharedCounter<Losses>, now: Losses, seen: &mut Losses) {
    if now != *seen {
        counter.add(now.saturating_sub(*seen));
        *seen = now;
    }
}

impl<F: Float, P: Hosted<F>> Processor<F> for PluginBlock<P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let start = io.output_frame();
        let recording = self.recording.value();
        let told = &mut self.told;
        let transport = self.transport.read(|song| match song {
            Some(song) => {
                *told = transport_at(song, start, recording);
                *told
            }
            // No transport to follow: the plugin keeps the last place and tempo, stopped.
            None => PluginTransport {
                playing: false,
                recording,
                ..*told
            },
        });
        let playing = transport.playing;
        self.rest.set_tail(self.notices.read(|&tail| tail));

        let silent = |&port: &AudioInput| io.audio_input_is_silent(port);
        let sound = !self.audio_inputs.iter().all(silent);
        let steady_time = self.steady_time.max(start);
        self.steady_time = Frame::new(steady_time.get().saturating_add(frames.get() as u64));

        let Some(plugin) = self.plugin.receive(|_| {}, |_, _| {}) else {
            for &port in &self.audio_outputs {
                io.silence_audio_output(port);
            }
            return;
        };
        let events = self.events_in.push(plugin, io);

        let (inputs, mut outputs) = io.audio();
        self.params.iter_mut().for_each(ParamControl::begin_block);
        for cell in Grid::new(GRID).cells(start, frames) {
            for param in &mut self.params {
                if cell.on_grid || param.is_unsent() {
                    param.push(plugin, &inputs, cell.range.start);
                }
            }
        }
        // The control inputs come after the plugin's own.
        let plugin_inputs = inputs.iter().take(self.audio_inputs.len());
        let audio_in: ArrayVec<Planes<'_, F>, MAX_PORTS_PER_KIND> =
            plugin_inputs.map(|(_, planes)| planes).collect();
        let mut audio_out: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> =
            outputs.iter_mut().map(|(_, planes)| planes).collect();
        let block = Block {
            frames,
            steady_time,
            transport,
            limit: self.limit,
        };
        let ran = plugin.run(block, &audio_in, &mut audio_out, &mut self.output);
        let is_silent = |out: &PlanesMut<'_, F>| {
            let planes = out.as_planes();
            planes
                .iter()
                .all(|plane| plane.iter().all(|&x| x == F::ZERO))
        };
        let silent: ArrayVec<bool, MAX_PORTS_PER_KIND> = audio_out
            .iter()
            .map(|out| ran.is_err() || is_silent(out))
            .collect();
        drop(audio_out);
        for (&port, _) in self
            .audio_outputs
            .iter()
            .zip(&silent)
            .filter(|(_, silent)| **silent)
        {
            io.silence_audio_output(port);
        }

        if ran == Err(BlockLost::Refused) {
            self.events_in.clear();
            self.params.iter_mut().for_each(ParamControl::forget);
            self.events_out.end_notes();
        }
        let sent = self.events_out.write(&self.output, io);
        self.count();
        let idle = self.rest.count_block(BlockSeen {
            status: ran.ok(),
            frames,
            input_silent: !sound && !events,
            output_silent: silent.iter().all(|&silent| silent) && !sent,
            has_notes: self.events_in.has_notes() || self.events_out.has_notes(),
            playing,
        });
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

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.transport.written()
            || self.notices.written()
            || self.plugin.get_mut().is_some_and(P::has_pending)
    }
}
