//! What the node does in a block.

use std::fmt;
use std::ops::Range;
use std::time::{Duration, Instant};

use arrayvec::ArrayVec;
use tutti_buffers::{Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_graph_controls::{Choice, Grid};
use tutti_graph_node::{
    AudioInput, AudioOutput, EventInput, EventOutput, EventWriter, Io, MAX_PORTS_PER_KIND,
    Processor,
};
use tutti_graph_transport::SyncedTransport;
use tutti_plugin_slot::{Away, Epoch, Gap, Instance, SlotBlock, SlotProcessor};
use tutti_plugin_types::{
    ErrorKind, Event, Output, Process, ProcessStatus, PushErrorKind, Transport as PluginTransport,
};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_slot::SlotReceiver;
use tutti_timeline::Machine;
use tutti_units::{Frame, Losses, Samples};

use crate::dry::DrySignal;
use crate::events_in::{self, EventSink, InputLosses};
use crate::events_out::{self, OutputLosses};
use crate::knobs::{GRID_FRAMES, KnobInput};
use crate::losses::LossWriters;
use crate::record::{NoteRecord, RecordHandover};
use crate::rest::{FinishedBlock, Rest};
use crate::song::transport_at;

/// The most stretches of one transport a block is cut into: one before the queued changes of a
/// transport and one from each.
const MAX_TRANSPORT_SPANS: usize = Machine::CAPACITY + 1;

/// The wait for a limit that no clock has room for, such as `Duration::MAX`.
const A_YEAR: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// The processor of a [`PluginNode`](crate::PluginNode).
pub(crate) struct PluginBlock<P: Instance, F: Float> {
    pub(crate) processor: SlotReceiver<SlotProcessor<P, F>>,
    pub(crate) node: NodeBlock<F>,
    /// The notes on the way, which the node that continues this one takes over.
    pub(crate) record: RecordHandover,
}

impl<P: Instance, F: Float> fmt::Debug for PluginBlock<P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginBlock").finish_non_exhaustive()
    }
}

/// All of the processor but what lends it the plugin.
#[derive(Debug)]
pub(crate) struct NodeBlock<F: Float> {
    /// The graph renders offline: a block may wait for the plugin.
    pub(crate) is_offline: bool,
    /// How long a block of a server is waited for.
    pub(crate) limit: Duration,
    pub(crate) audio_inputs: Box<[AudioInput]>,
    pub(crate) audio_outputs: Box<[AudioOutput]>,
    pub(crate) event_inputs: Box<[EventInput]>,
    pub(crate) event_outputs: Box<[EventOutput]>,
    pub(crate) knobs: Box<[KnobInput]>,
    pub(crate) transport: SyncedTransport,
    /// What the plugin was last told of the transport.
    pub(crate) last_transport: PluginTransport,
    /// Whether the host records.
    pub(crate) recording: Choice<bool>,
    pub(crate) output: Output,
    /// What `output` had counted when it was last asked.
    pub(crate) output_counted: Losses,
    pub(crate) dry: DrySignal<F>,
    pub(crate) rest: Rest,
    pub(crate) values_epoch_seen: Option<Epoch>,
    pub(crate) writers: LossWriters,
}

/// A stretch of a block with one transport.
struct TransportSpan {
    /// The frames in the block.
    frames: Range<usize>,
    transport: PluginTransport,
}

/// What has come of the block of the graph so far.
struct BlockProgress {
    /// The plugin failed in it and was reset: it is not called again for this block.
    is_reset: bool,
    deadline: Option<Instant>,
    /// The plugin, or the gap where it is not, has nothing to do.
    is_idle: bool,
    /// The plugin is there and did not play some of it.
    is_lost: bool,
}

/// A block of the graph on its way through the node.
struct GraphBlock<'a, 'b, 'c, F: Float> {
    record: &'a mut NoteRecord,
    io: &'a mut Io<'b, 'c, F>,
    progress: BlockProgress,
}

/// Pushes the events of a block the slot is busy for, which it keeps for the next one.
struct GapEventSink<'a, 'b, F: Float>(&'a mut Gap<'b, F>);

impl<F: Float> EventSink for GapEventSink<'_, '_, F> {
    fn give(&mut self, event: Timed<Event<'_>>) -> Result<(), PushErrorKind> {
        self.0.push_event(event).map_err(|error| error.kind())
    }
}

/// Pushes the events given to a block of the plugin.
struct PluginEventSink<'a, 'b, P: Instance, F: Float> {
    block: &'a mut SlotBlock<'b, P, F>,
    /// The events it refused.
    refused: u64,
}

impl<P: Instance, F: Float> EventSink for PluginEventSink<'_, '_, P, F> {
    fn give(&mut self, event: Timed<Event<'_>>) -> Result<(), PushErrorKind> {
        let pushed = self.block.push_event(event);
        self.refused += u64::from(pushed.is_err());
        pushed.map_err(|error| error.kind())
    }
}

impl<F: Float> NodeBlock<F> {
    /// Cuts the block of `frames` frames at `start` where the transport changes.
    fn spans(
        &mut self,
        start: Frame,
        frames: Samples,
    ) -> ArrayVec<TransportSpan, MAX_TRANSPORT_SPANS> {
        let recording = self.recording.value();
        let last_transport = &mut self.last_transport;
        self.transport
            .read(start..start + frames, |song| match song {
                Some(song) => {
                    let offset = |frame: Frame| (frame.get() - start.get()) as usize;
                    let spans = song.spans(start..start + frames);
                    spans
                        .map(|(span, song)| {
                            *last_transport = transport_at(song, span.start, recording);
                            TransportSpan {
                                frames: offset(span.start)..offset(span.end),
                                transport: *last_transport,
                            }
                        })
                        .collect()
                }
                // No transport to follow: the plugin keeps the last place and tempo, stopped.
                None => {
                    let transport = PluginTransport {
                        playing: false,
                        recording,
                        ..*last_transport
                    };
                    let frames = 0..frames.get();
                    [TransportSpan { frames, transport }].into_iter().collect()
                }
            })
    }

    fn inputs_are_silent(&self, io: &Io<'_, '_, F>) -> bool {
        let silent = |&port: &AudioInput| io.audio_input_is_silent(port);
        self.audio_inputs.iter().all(silent)
    }

    /// Ends the notes the plugin sent, and lifts its pedals, on the wires, at `at`. What finds
    /// no room stays for [`NoteRecord`]'s next turn.
    fn end_sent(&self, record: &mut NoteRecord, io: &mut Io<'_, '_, F>, at: Samples) {
        for (port, &output) in self.event_outputs.iter().enumerate() {
            let mut writer = io.event_output(output);
            record.release(port, |packet| writer.push_at(at, packet).is_ok());
        }
    }

    /// Takes in the plugin's `notes` epoch. Where its notes have ended since the node last
    /// looked, what it was given is forgotten, and what it sent is ended on the wires at `at`.
    fn follow_notes(
        &self,
        record: &mut NoteRecord,
        io: &mut Io<'_, '_, F>,
        notes: Epoch,
        at: Samples,
    ) {
        if let Some(before) = record.notes_epoch.replace(notes)
            && before != notes
        {
            record.forget_inputs();
            self.end_sent(record, io, at);
        }
    }

    /// Gives `plugin` the events of the frames `span` of the block, and with `is_final` what ends
    /// the notes it was given. Counts what it did not take. Returns whether there was an event.
    fn give_events(
        &self,
        plugin: &mut impl EventSink,
        record: &mut NoteRecord,
        io: &Io<'_, '_, F>,
        span: &Range<usize>,
        is_final: bool,
    ) -> bool {
        let mut lost = InputLosses::default();
        // Before anything new: what an earlier node left that this one cannot go on from.
        for port in &mut record.retired {
            port.release(plugin, &mut lost, Samples::ZERO);
        }
        let ports = self.event_inputs.iter();
        let any = events_in::push(
            &mut record.inputs,
            &record.clock,
            plugin,
            &mut lost,
            ports.map(|&port| io.event_input(port)),
            io.output_frame(),
            span.clone(),
        );
        if is_final {
            let last = Samples::new(span.len().saturating_sub(1));
            for port in &mut record.inputs {
                port.release(plugin, &mut lost, last);
            }
        }
        for port in record.inputs.iter_mut().chain(&mut record.retired) {
            let counted = port.take_losses();
            lost.input += counted.input;
            lost.unsupported += counted.unsupported;
        }
        add(&self.writers.input, lost.input);
        add(&self.writers.unsupported, lost.unsupported);
        any
    }

    /// Counts the events of the frames `span` of the block, which no plugin gets. Returns how
    /// many there were.
    fn drop_events(&self, io: &Io<'_, '_, F>, span: &Range<usize>) -> usize {
        let mut dropped = 0;
        for &port in &self.event_inputs {
            let events = io.event_input(port);
            let inside = events
                .iter()
                .filter(|event| span.contains(&event.offset.get()));
            dropped += inside.count();
        }
        if dropped > 0 {
            self.writers.input.add(Losses::lost(dropped as u64));
        }
        dropped
    }

    /// Plays the frames `span` of the block with no plugin.
    fn play_gap(
        &mut self,
        mut gap: Gap<'_, F>,
        graph_block: &mut GraphBlock<'_, '_, '_, F>,
        span: &Range<usize>,
        is_final: bool,
    ) {
        let GraphBlock {
            record,
            io,
            progress,
        } = graph_block;
        let is_busy = gap.away() == Away::Busy;
        let has_events = if is_busy {
            // It is there, and has what it had, unless the gap says its notes have ended: before
            // these events, which the slot keeps for its next block.
            progress.is_lost = true;
            if record.notes_epoch.is_some() {
                let (notes, at) = (gap.notes_epoch(), Samples::new(span.start));
                self.follow_notes(record, io, notes, at);
            }
            self.give_events(&mut GapEventSink(&mut gap), record, io, span, is_final)
        } else {
            record.forget_inputs();
            self.end_sent(record, io, Samples::new(span.start));
            self.knobs.iter_mut().for_each(KnobInput::forget_pushed);
            self.drop_events(io, span) > 0
        };
        let input_silent = self.inputs_are_silent(io);
        let (_, mut outputs) = io.audio();
        let mut whole: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> =
            outputs.iter_mut().map(|(_, planes)| planes).collect();
        let mut out: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> = whole
            .iter_mut()
            .map(|planes| planes.slice_mut(span.clone()))
            .collect();
        if self.dry.is_effect() {
            self.dry.write_delayed(&mut out, span.start);
            gap.fade_into(&mut out);
        } else {
            gap.fill(&mut out);
        }
        let output_silent = out.iter().all(is_silent);
        progress.is_idle = self.rest.count_block(FinishedBlock {
            status: (!is_busy).then_some(ProcessStatus::ContinueIfNotQuiet),
            frames: Samples::new(span.len()),
            input_silent: input_silent && !has_events,
            output_silent,
            has_notes: false,
            playing: false,
        });
    }

    /// Plays the frames `piece` of the block, which the plugin takes in one call.
    fn play_piece<P: Instance>(
        &mut self,
        mut block: SlotBlock<'_, P, F>,
        graph_block: &mut GraphBlock<'_, '_, '_, F>,
        piece: Range<usize>,
        transport: PluginTransport,
        is_final: bool,
    ) {
        let GraphBlock {
            record,
            io,
            progress,
        } = graph_block;
        let start = io.output_frame();
        let at = Samples::new(piece.start);
        let frames = Samples::new(piece.len());

        if record.notes_epoch.is_none() {
            // Nothing is known of what it has sounding.
            block.end_notes();
        }
        self.follow_notes(record, io, block.notes_epoch(), at);
        if self.values_epoch_seen.replace(block.values_epoch()) != Some(block.values_epoch()) {
            self.knobs.iter_mut().for_each(KnobInput::forget_pushed);
        }

        let input_silent = self.inputs_are_silent(io);
        // Before this piece's events: what the processor lost of those of earlier blocks, as of
        // one that failed.
        let (input, output) = record.take_processor_losses(block.counts());
        if input > 0 {
            self.writers.input.add(Losses::lost(input));
        }
        add(&self.writers.output, output);
        let mut sink = PluginEventSink {
            block: &mut block,
            refused: 0,
        };
        let events = self.give_events(&mut sink, record, io, &piece, is_final);
        record.refused += sink.refused;

        let (inputs, mut outputs) = io.audio();
        for cell in Grid::new(GRID_FRAMES).cells(start + at, frames) {
            let offset = cell.range.start;
            if cell.on_grid || offset == 0 {
                for knob in &mut self.knobs {
                    knob.push(
                        &mut block,
                        &inputs,
                        (piece.start + offset, cell.on_grid),
                        Samples::new(offset),
                    );
                }
            }
        }
        self.rest.set_tail(block.tail());
        // The control inputs come after the plugin's own.
        let audio_in: ArrayVec<Planes<'_, F>, MAX_PORTS_PER_KIND> = inputs
            .iter()
            .take(self.audio_inputs.len())
            .map(|(_, planes)| planes.slice(piece.clone()))
            .collect();
        let mut whole: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> =
            outputs.iter_mut().map(|(_, planes)| planes).collect();
        let mut audio_out: ArrayVec<PlanesMut<'_, F>, MAX_PORTS_PER_KIND> = whole
            .iter_mut()
            .map(|planes| planes.slice_mut(piece.clone()))
            .collect();
        let mut process = Process::new(frames);
        process.transport = Some(transport);
        process.audio_in = &audio_in;
        process.audio_out = &mut audio_out;
        let limit = self.limit;
        let deadline = *progress.deadline.get_or_insert_with(|| {
            let now = Instant::now();
            now.checked_add(limit).unwrap_or(now + A_YEAR)
        });
        self.output.clear();
        let status = block.process_deadline(process, deadline, &mut self.output);
        if let Err(error) = &status {
            progress.is_lost = true;
            // After these the slot keeps what the plugin was not given, and answers at once
            // until the plugin has caught up: the rest of the block is offered to it all the same,
            // which is how its events get to the slot.
            progress.is_reset = !matches!(
                error.kind(),
                ErrorKind::TimedOut
                    | ErrorKind::Busy
                    | ErrorKind::InvalidInput
                    | ErrorKind::WrongThread
            );
            self.knobs.iter_mut().for_each(KnobInput::forget_pushed);
        }
        let output_silent = audio_out.iter().all(is_silent);
        drop(audio_out);
        drop(whole);

        let sent = self.write_events(record, io, at);
        progress.is_idle = self.rest.count_block(FinishedBlock {
            status: status.ok(),
            frames,
            // Kept awake while an input may go silent.
            input_silent: input_silent && !events && !record.is_awaiting_input(),
            output_silent: output_silent && !sent,
            has_notes: record.has_notes(),
            playing: transport.playing,
        });
    }

    /// Writes what the plugin sent in a call that began at the frame `at` of the block. Returns
    /// whether there was anything.
    fn write_events(
        &mut self,
        record: &mut NoteRecord,
        io: &mut Io<'_, '_, F>,
        at: Samples,
    ) -> bool {
        let mut output_losses = OutputLosses::default();
        let mut any = false;
        let has = |port: u16| usize::from(port) < self.event_outputs.len();
        for event in self.output.events() {
            if !events_out::port_of(&event.value).is_some_and(has) {
                output_losses.output += Losses::refused(1);
            }
        }
        for (port, &output) in (0..).zip(&self.event_outputs) {
            let Some(sent) = record.outputs.get_mut(usize::from(port)) else {
                continue;
            };
            let mut writer = io.event_output(output);
            // The ends that found no room before go first.
            sent.release_pending(|packet| writer.push_at(at, packet).is_ok());
            let events = self.output.events();
            for event in events.filter(|event| events_out::port_of(&event.value) == Some(port)) {
                any = true;
                let event = Timed::new(at + event.offset, event.value);
                events_out::write(sent, &mut writer, &event, &mut output_losses);
            }
        }
        let lost = self.output.losses();
        output_losses.output += lost.saturating_sub(self.output_counted);
        self.output_counted = lost;
        add(&self.writers.output, output_losses.output);
        add(&self.writers.unsupported, output_losses.unsupported);
        any
    }

    /// One block of the graph. `is_final` for the node's last, which ends the notes.
    fn run<P: Instance>(
        &mut self,
        processor: &mut SlotProcessor<P, F>,
        record: &mut NoteRecord,
        io: &mut Io<'_, '_, F>,
        spans: ArrayVec<TransportSpan, MAX_TRANSPORT_SPANS>,
        is_final: bool,
    ) -> bool {
        self.knobs.iter_mut().for_each(KnobInput::begin_block);
        // Asked before the blocks too: a node that took no record over counts from here on.
        let dropped = record.take_dropped(processor.events_dropped());
        add(&self.writers.input, dropped);
        let last = io.block_frames().get();
        let mut graph_block = GraphBlock {
            record,
            io,
            progress: BlockProgress {
                is_reset: false,
                deadline: None,
                is_idle: false,
                is_lost: false,
            },
        };
        for span in spans {
            let mut at = span.frames.start;
            while at < span.frames.end {
                if graph_block.progress.is_reset {
                    self.silence_rest(&mut graph_block, &(at..span.frames.end));
                    break;
                }
                let block = if self.is_offline {
                    processor.begin()
                } else {
                    processor.try_begin()
                };
                match block {
                    Ok(block) => {
                        let most = block.max_block().get();
                        let end = span.frames.end.min(at + most);
                        let is_final = is_final && end == last;
                        let (piece, transport) = (at..end, span.transport);
                        self.play_piece(block, &mut graph_block, piece, transport, is_final);
                        at = end;
                    }
                    Err(gap) => {
                        let rest = at..span.frames.end;
                        let is_final = is_final && rest.end == last;
                        self.play_gap(gap, &mut graph_block, &rest, is_final);
                        at = span.frames.end;
                    }
                }
            }
        }
        let progress = graph_block.progress;
        let dropped = graph_block.record.take_dropped(processor.events_dropped());
        add(&self.writers.input, dropped);
        if progress.is_lost {
            self.writers.blocks.add(Losses::lost(1));
        }
        progress.is_idle
    }

    /// The frames `span` after a plugin that failed: silence, and the events are lost.
    fn silence_rest(&mut self, graph_block: &mut GraphBlock<'_, '_, '_, F>, span: &Range<usize>) {
        self.drop_events(graph_block.io, span);
        let (_, mut outputs) = graph_block.io.audio();
        for (_, mut planes) in outputs.iter_mut() {
            planes.slice_mut(span.clone()).silence();
        }
        graph_block.progress.is_idle = false;
    }

    fn silence_outputs(&self, io: &mut Io<'_, '_, F>) {
        for &port in &self.audio_outputs {
            io.silence_audio_output(port);
        }
    }
}

/// Whether every sample is zero.
fn is_silent<F: Float>(planes: &PlanesMut<'_, F>) -> bool {
    planes
        .iter()
        .all(|plane| plane.iter().all(|&x| x == F::ZERO))
}

fn add(counter: &SharedCounterWriter<Losses>, losses: Losses) {
    if losses != Losses::ZERO {
        counter.add(losses);
    }
}

impl<P: Instance, F: Float> PluginBlock<P, F> {
    fn block(&mut self, io: &mut Io<'_, '_, F>, is_final: bool) {
        let node = &mut self.node;
        // The transport is read every block, with the plugin here or not.
        let spans = node.spans(io.output_frame(), io.block_frames());
        node.dry.feed(&node.audio_inputs, io);
        let processor = self.processor.receive(|_| {}, |_, _| {});
        // Only another node of the same record has it, for its own block.
        let record = self.record.lock(|port, sent| {
            if let Some(&output) = node.event_outputs.get(port) {
                let mut writer = io.event_output(output);
                sent.release(|packet| writer.push_at(Samples::ZERO, packet).is_ok());
                if sent.release_count() > 0 {
                    node.writers.output.add(Losses::refused(1));
                }
            }
        });
        let (Some(processor), Some(mut record)) = (processor, record) else {
            node.writers.blocks.add(Losses::lost(1));
            return node.silence_outputs(io);
        };
        let is_idle = node.run(processor, &mut record, io, spans, is_final);
        for &port in &node.audio_outputs {
            if is_silent(&io.audio_output(port)) {
                io.silence_audio_output(port);
            }
        }
        if is_idle && !processor.has_work() {
            io.report_idle();
        }
    }
}

impl<P: Instance, F: Float> Processor<F> for PluginBlock<P, F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.block(io, false);
    }

    /// The node is removed: the notes it gave the plugin end there, and those the plugin sent end
    /// on the wires.
    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        self.block(io, true);
        let last = Samples::new(io.block_frames().get().saturating_sub(1));
        if let Some(mut record) = self.record.lock(|_, _| {}) {
            self.node.end_sent(&mut record, io, last);
        }
    }

    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        let outputs = self.node.event_outputs.iter();
        let Some(port) = outputs.into_iter().position(|&output| output == port) else {
            return;
        };
        self.record
            .release(port, |packet| events.push_at(Samples::ZERO, packet).is_ok());
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.node.transport.wakes(first, frames)
            || self
                .processor
                .get_mut()
                .is_none_or(|processor| processor.has_work())
    }
}
