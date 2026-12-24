//! The final call of the nodes that pass their packets on: a [`SentNotes`] and its Note Offs.

use tutti_graph_node::{Declaration, EventWriter};
use tutti_midi_effects::SentNotes;
use tutti_units::Samples;

use crate::notes::MOST_NOTES;
use crate::stepped::releases;

/// The record of a node that keeps `capacity` notes, and its final call asked of `ports` with room
/// for a Note Off for each.
pub(crate) fn keep_for(ports: &mut Declaration, capacity: usize) -> SentNotes {
    let capacity = capacity.min(MOST_NOTES);
    ports.set_final_call(releases(capacity));
    SentNotes::new(capacity)
}

/// Writes the Note Offs of what sounds into `out`: the output of a removed node, at the first
/// frame of its last block, or a removed wire, where the graph moves them up to the block's last
/// event.
pub(crate) fn note_offs(sent: &SentNotes, out: &mut EventWriter<'_>) {
    sent.note_offs(|off| out.push_at(Samples::ZERO, off).is_ok());
}
