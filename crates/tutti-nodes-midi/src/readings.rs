//! What the handle of a node reads: the counts of what did not come out as it went in.

use tutti_midi_effects::Counts;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::Losses;

/// What a node that keeps track of notes, such as [`Transpose`](crate::Transpose), lost.
///
/// Each count is from when the node was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct NoteLosses {
    /// What did not come out on time: Note Ons and other messages refused, and Note Offs sent late.
    pub notes: Losses,
    /// The notes and per-note messages the settings gave no output for: out of range or filtered
    /// out.
    pub unmapped: Losses,
    /// The Note Offs that matched no Note On, and were not sent.
    pub unmatched_note_offs: Losses,
}

/// What a node that keeps track of notes and can follow a transport, such as
/// [`Arpeggiator`](crate::Arpeggiator), lost.
///
/// Each count is from when the node was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SyncedNoteLosses {
    /// What did not come out on time: Note Ons and other messages refused, and Note Offs sent late.
    /// An echo past the capacity of a [`MidiDelay`](crate::MidiDelay) counts as a refused note.
    pub notes: Losses,
    /// The notes and per-note messages the node had no output for.
    pub unmapped: Losses,
    /// The Note Offs that matched no Note On, and were not sent.
    pub unmatched_note_offs: Losses,
    /// Transport changes the node did not follow.
    ///
    /// Changes published after their frame was rendered count as lost, and transports at another
    /// rate than the graph's as refused. A free node reads no transport.
    pub transport: Losses,
}

/// The readers of the counts of a node that keeps track of notes. A clone reads the same counts.
#[derive(Clone, Debug)]
pub(crate) struct NoteReadings {
    notes: SharedCounter<Losses>,
    unmapped: SharedCounter<Losses>,
    unmatched_note_offs: SharedCounter<Losses>,
}

/// What a node adds to: the writers behind a [`NoteReadings`].
#[derive(Clone, Debug)]
pub(crate) struct NoteCounters {
    notes: SharedCounterWriter<Losses>,
    unmapped: SharedCounterWriter<Losses>,
    unmatched_note_offs: SharedCounterWriter<Losses>,
}

impl NoteReadings {
    /// The counts of a new node, and the writers the node counts with.
    pub(crate) fn new() -> (NoteCounters, Self) {
        let (notes_writer, notes) = shared_counter();
        let (unmapped_writer, unmapped) = shared_counter();
        let (offs_writer, unmatched_note_offs) = shared_counter();
        let counters = NoteCounters {
            notes: notes_writer,
            unmapped: unmapped_writer,
            unmatched_note_offs: offs_writer,
        };
        let readings = Self {
            notes,
            unmapped,
            unmatched_note_offs,
        };
        (counters, readings)
    }

    /// The counts as they are now.
    pub(crate) fn losses(&self) -> NoteLosses {
        NoteLosses {
            notes: self.notes.get(),
            unmapped: self.unmapped.get(),
            unmatched_note_offs: self.unmatched_note_offs.get(),
        }
    }

    /// The counts as they are now, with those of the changes of the transport.
    pub(crate) fn synced_losses(&self, transport: &SharedCounter<Losses>) -> SyncedNoteLosses {
        let NoteLosses {
            notes,
            unmapped,
            unmatched_note_offs,
        } = self.losses();
        SyncedNoteLosses {
            notes,
            unmapped,
            unmatched_note_offs,
            transport: transport.get(),
        }
    }
}

impl NoteCounters {
    /// Adds what `now` counts past `seen`, and keeps `now` in `seen`.
    pub(crate) fn add(&self, now: Counts, seen: &mut Counts) {
        if now == *seen {
            return;
        }
        self.notes.add(
            now.refused_notes.saturating_sub(seen.refused_notes)
                + now.refused_messages.saturating_sub(seen.refused_messages)
                + now.late_note_offs.saturating_sub(seen.late_note_offs),
        );
        let unmapped = (now.dropped_notes - seen.dropped_notes)
            .saturating_add(now.dropped_messages - seen.dropped_messages);
        self.unmapped.add(Losses::lost(unmapped));
        self.unmatched_note_offs.add(Losses::lost(
            now.unmatched_note_offs - seen.unmatched_note_offs,
        ));
        *seen = now;
    }
}
