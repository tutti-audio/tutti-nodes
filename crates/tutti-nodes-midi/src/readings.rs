//! What the handle of a node reads: the counts of what did not come out as it went in.

use tutti_midi_effects::Counts;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::Losses;

/// The counts of a node that keeps track of notes, such as [`Transpose`](crate::Transpose).
///
/// Each counts from when the node was made, and a clone reads the same count.
#[derive(Clone, Debug)]
pub struct NoteReadings {
    /// What did not come out on time: Note Ons and other messages refused, and Note Offs sent late.
    pub losses: SharedCounter<Losses>,
    /// The notes and per-note messages the settings gave no output for: out of range or filtered
    /// out.
    pub unmapped: SharedCounter<Losses>,
    /// The Note Offs that matched no Note On, and were not sent.
    pub unmatched_note_offs: SharedCounter<Losses>,
}

/// What a node adds to: the writers behind a [`NoteReadings`].
#[derive(Clone, Debug)]
pub(crate) struct NoteCounters {
    losses: SharedCounterWriter<Losses>,
    unmapped: SharedCounterWriter<Losses>,
    unmatched_note_offs: SharedCounterWriter<Losses>,
}

impl NoteReadings {
    /// The counts of a new node, and the writers the node counts with.
    pub(crate) fn new() -> (NoteCounters, Self) {
        let (losses_writer, losses) = shared_counter();
        let (unmapped_writer, unmapped) = shared_counter();
        let (offs_writer, unmatched_note_offs) = shared_counter();
        let counters = NoteCounters {
            losses: losses_writer,
            unmapped: unmapped_writer,
            unmatched_note_offs: offs_writer,
        };
        let readings = Self {
            losses,
            unmapped,
            unmatched_note_offs,
        };
        (counters, readings)
    }
}

impl NoteCounters {
    /// Adds what `now` counts past `seen`, and keeps `now` in `seen`.
    pub(crate) fn add(&self, now: Counts, seen: &mut Counts) {
        if now == *seen {
            return;
        }
        let refused = (now.refused_notes - seen.refused_notes)
            .saturating_add(now.refused_messages - seen.refused_messages);
        self.losses
            .add(Losses::refused(refused) + Losses::late(now.late_note_offs - seen.late_note_offs));
        let unmapped = (now.dropped_notes - seen.dropped_notes)
            .saturating_add(now.dropped_messages - seen.dropped_messages);
        self.unmapped.add(Losses::lost(unmapped));
        self.unmatched_note_offs.add(Losses::lost(
            now.unmatched_note_offs - seen.unmatched_note_offs,
        ));
        *seen = now;
    }
}
