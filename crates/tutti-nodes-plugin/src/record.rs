//! The notes and pedals on the way through a node: those the plugin was given, and those it sent.
//!
//! Each node has a record of its own, made where the node is prepared. A node that continues
//! another takes over what sounds and what is down at its first block, on the audio thread: no
//! other thread ever locks a record that plays.

use std::mem;
use std::sync::{Arc, MutexGuard};

use tutti_graph_node::MAX_PORTS_PER_KIND;
use tutti_midi1::FrameClock;
use tutti_plugin_slot::Epoch;
use tutti_plugin_slot::tutti_plugin_types::ProcessorCounts;
use tutti_rt_lock::Mutex;
use tutti_ump::Ump;
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sender::Record;
use tutti_units::{Losses, SampleRate, Semitones};

use crate::events_in::InputPort;

#[derive(Debug)]
pub(crate) struct NoteRecord {
    /// The plugin's, as of the last block. `None` before the first: nothing is known of what the
    /// plugin has sounding.
    pub(crate) notes_epoch: Option<Epoch>,
    /// One for each event input of the plugin.
    pub(crate) inputs: Vec<InputPort>,
    /// The inputs of earlier nodes that none of [`inputs`](Self::inputs) can go on from: the
    /// plugin is to be given what ends them.
    pub(crate) retired: Vec<InputPort>,
    /// One for each event output of the plugin.
    pub(crate) outputs: Vec<Record>,
    pub(crate) clock: FrameClock,
    /// What the plugin's processor had counted as lost when it was last asked. It counts for as
    /// long as it is in the slot, whichever node plays it. `None` before the first block.
    counted: Option<ProcessorLosses>,
    /// The events a block refused since then, which this crate has counted itself.
    pub(crate) refused: u64,
    /// What the slot had counted, when it was last asked, of the events it kept for a later block
    /// and then dropped. `None` before the first block.
    dropped: Option<Losses>,
}

/// What a plugin's processor has lost, in all: of the events pushed to it, and of those it sent.
#[derive(Debug, Clone, Copy, Default)]
struct ProcessorLosses {
    input: Losses,
    output: Losses,
}

impl NoteRecord {
    /// The record of a node with these ports, with nothing sounding. It allocates all it will
    /// ever need.
    pub(crate) fn new(
        (inputs, outputs): (usize, usize),
        groups: GroupsSpanned,
        bend_range: Semitones,
        notes: usize,
        rate: SampleRate,
    ) -> Self {
        let ports = (0..inputs).map(|port| u16::try_from(port).unwrap_or(u16::MAX));
        Self {
            notes_epoch: None,
            inputs: ports
                .map(|port| InputPort::new(port, groups, bend_range, notes))
                .collect(),
            retired: Vec::with_capacity(MAX_PORTS_PER_KIND),
            outputs: (0..outputs).map(|_| Record::new(notes)).collect(),
            clock: FrameClock::new(rate),
            counted: None,
            refused: 0,
            dropped: None,
        }
    }

    /// Takes what sounds and what is down from `old`, which is left with nothing. An input that
    /// was made another way, or whose port is gone, is [retired](Self::retired). `end` gets what
    /// an output sent that this record has no room of the same size for, to end it on the wires.
    ///
    /// An output this record has no port for stays with `old`. The node of `old` ends what it
    /// sent: the graph has a node release the wires that the edit which removes it removes too.
    ///
    /// It moves what is there, and neither allocates nor frees.
    fn take_over(&mut self, old: &mut Self, mut end: impl FnMut(usize, &mut Record)) {
        self.notes_epoch = old.notes_epoch.take();
        self.counted = old.counted.take();
        self.refused = mem::take(&mut old.refused);
        self.dropped = old.dropped.take();
        for at in (0..old.inputs.len()).rev() {
            match self.inputs.get_mut(at) {
                Some(input) if input.is_like(&old.inputs[at]) => {
                    mem::swap(input, &mut old.inputs[at]);
                }
                _ => {
                    if old.inputs[at].has_unended() && self.retired.len() < self.retired.capacity()
                    {
                        self.retired.push(old.inputs.swap_remove(at));
                    }
                }
            }
        }
        while self.retired.len() < self.retired.capacity()
            && let Some(port) = old.retired.pop()
        {
            self.retired.push(port);
        }
        for (port, (sent, before)) in self.outputs.iter_mut().zip(&mut old.outputs).enumerate() {
            if sent.capacity() == before.capacity() {
                mem::swap(sent, before);
            } else {
                end(port, before);
            }
        }
    }

    /// Takes in the `counts` of the plugin's processor. Returns the input events and the output
    /// it has lost since the last call, without those refused to a block. Nothing on the first.
    pub(crate) fn take_processor_losses(&mut self, counts: ProcessorCounts) -> (u64, Losses) {
        let now = ProcessorLosses {
            input: counts.input_events_lost,
            output: counts.output_lost,
        };
        let refused = mem::take(&mut self.refused);
        let Some(mut before) = self.counted.replace(now) else {
            return (0, Losses::ZERO);
        };
        // Counts that went down are those of another processor, which began at nothing.
        if now.input.total() < before.input.total() || now.output.total() < before.output.total() {
            before = ProcessorLosses::default();
        }
        (
            now.input
                .total()
                .saturating_sub(before.input.total())
                .saturating_sub(refused),
            now.output.saturating_sub(before.output),
        )
    }

    /// Takes in the count of [`events_dropped`](tutti_plugin_slot::SlotProcessor::events_dropped).
    /// Returns what was dropped since the last call. Nothing on the first.
    pub(crate) fn take_dropped(&mut self, now: Losses) -> Losses {
        let before = self.dropped.replace(now).unwrap_or(now);
        now.saturating_sub(before)
    }

    /// Forgets what the plugin was given, which it no longer has.
    pub(crate) fn forget_inputs(&mut self) {
        for port in self.inputs.iter_mut().chain(&mut self.retired) {
            port.forget_sent();
        }
    }

    /// Whether a note is down, at the plugin's inputs or its outputs.
    pub(crate) fn has_notes(&self) -> bool {
        self.inputs.iter().any(InputPort::has_notes_down)
            || self.retired.iter().any(InputPort::has_unended)
            || self.outputs.iter().any(|port| port.release_count() > 0)
    }

    /// Whether an input that sends Active Sensing is being waited on: it may go silent, and then
    /// its notes are ended.
    pub(crate) fn is_awaiting_input(&self) -> bool {
        self.inputs.iter().any(InputPort::is_awaiting_input)
    }

    /// Ends the notes the plugin sent from the output `port`, and lifts the pedals it left down.
    pub(crate) fn release(&mut self, port: usize, emit: impl FnMut(Ump) -> bool) {
        if let Some(record) = self.outputs.get_mut(port) {
            record.release(emit);
        }
    }
}

/// The record of the node that played last, of those that continue one another. Only audio
/// threads lock it.
pub(crate) type PlayingRecord = Arc<Mutex<Option<Arc<Mutex<NoteRecord>>>>>;

/// The [`PlayingRecord`] before any node has played. A node tries it on the audio thread, so it is
/// made [initialized](Mutex::new_initialized): no lock of it allocates there.
pub(crate) fn new_playing_record() -> PlayingRecord {
    Arc::new(Mutex::new_initialized(None))
}

/// The record of one node, and its turn at being the one that plays.
#[derive(Debug)]
pub(crate) struct RecordHandover {
    record: Arc<Mutex<NoteRecord>>,
    playing: PlayingRecord,
    /// Before the turn, this node's record, to put in `playing`. After it, the record taken over
    /// from, which is dropped with the node and not on the audio thread.
    spare: Option<Arc<Mutex<NoteRecord>>>,
    has_taken_over: bool,
}

impl RecordHandover {
    pub(crate) fn new(record: NoteRecord, playing: &PlayingRecord) -> Self {
        // Tried on the audio thread first.
        let record = Arc::new(Mutex::new_initialized(record));
        Self {
            spare: Some(Arc::clone(&record)),
            record,
            playing: Arc::clone(playing),
            has_taken_over: false,
        }
    }

    /// This node's record for a block, having taken over from the node that played last if this
    /// is the first. `end` is as for [`NoteRecord::take_over`].
    ///
    /// `None` only while a node that continues this one, or one that this one continues, runs
    /// on another thread at the same moment, which two nodes under one key of a graph never do.
    pub(crate) fn lock(
        &mut self,
        end: impl FnMut(usize, &mut Record),
    ) -> Option<MutexGuard<'_, NoteRecord>> {
        let mut record = self.record.try_lock()?;
        if !self.has_taken_over {
            let mut playing = self.playing.try_lock()?;
            if let Some(old) = playing.as_ref() {
                record.take_over(&mut *old.try_lock()?, end);
            }
            mem::swap(&mut *playing, &mut self.spare);
            self.has_taken_over = true;
        }
        Some(record)
    }

    /// Ends the notes the plugin sent from the output `port`, and lifts the pedals it left down,
    /// those of the node it has yet to take over from too.
    pub(crate) fn release(&mut self, port: usize, mut emit: impl FnMut(Ump) -> bool) {
        if let Some(mut record) = self.record.try_lock() {
            record.release(port, &mut emit);
        }
        if !self.has_taken_over
            && let Some(playing) = self.playing.try_lock()
            && let Some(old) = playing.as_ref()
            && let Some(mut old) = old.try_lock()
        {
            old.release(port, emit);
        }
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use tutti_nodes_contract::midi::{first_address, midi2_ump, note_on};

    use super::*;

    fn record(outputs: usize) -> NoteRecord {
        let (groups, bend) = (GroupsSpanned::MIN, Semitones::new(2.0));
        NoteRecord::new((0, outputs), groups, bend, 16, SampleRate::HZ_48000)
    }

    /// The test plugin's ports cannot be made fewer under a running node, so this asks the
    /// record alone.
    #[test]
    fn an_output_the_next_node_lacks_stays_to_be_ended() {
        let on = midi2_ump(first_address(), note_on(60, 0x8000));
        let (mut old, mut next) = (record(2), record(1));
        assert!(old.outputs[1].send(on, |_| true));
        next.take_over(&mut old, |_, _| panic!("no port of another size"));
        let mut ended = 0;
        old.release(1, |_| {
            ended += 1;
            true
        });
        assert_eq!(ended, 1);
    }
}
