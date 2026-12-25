//! What the handle of a node reads: the counts of what did not come out as it went in.

use tutti_midi_effects::Counts;
use tutti_rt_metrics::SharedCounter;
use tutti_units::Losses;

/// The counts of a node that keeps notes: [`Transpose`](crate::Transpose),
/// [`ChannelMap`](crate::ChannelMap) and [`MidiFilter`](crate::MidiFilter). Each counts from when
/// the node was made, and a clone reads the same count.
#[derive(Clone, Debug)]
pub struct NoteReadings {
    /// What the graph did not get, or got late: Note Ons and other messages refused (`refused`),
    /// and Note Offs sent after their frame (`late`).
    pub losses: SharedCounter<Losses>,
    /// The notes, and the per-note messages, the settings gave no output for: out of range, or
    /// filtered out (`lost`).
    pub unmapped: SharedCounter<Losses>,
    /// The Note Offs that matched no Note On, and were not sent (`lost`).
    pub unmatched_note_offs: SharedCounter<Losses>,
}

impl NoteReadings {
    pub(crate) fn new() -> Self {
        Self {
            losses: SharedCounter::new(),
            unmapped: SharedCounter::new(),
            unmatched_note_offs: SharedCounter::new(),
        }
    }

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
