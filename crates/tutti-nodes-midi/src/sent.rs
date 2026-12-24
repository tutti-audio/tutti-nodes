//! The final call of the nodes that pass their packets on: a [`SentNotes`] and its Note Offs.

use tutti_graph_node::{Declaration, EventWriter};
use tutti_midi_effects::SentNotes;
use tutti_units::Samples;

use crate::notes::MOST_NOTES;
use crate::stepped::releases as room;

/// The record of a node that keeps `capacity` notes, and its final call asked of `ports` with room
/// for its releases.
pub(crate) fn keep_for(ports: &mut Declaration, capacity: usize) -> SentNotes {
    let capacity = capacity.min(MOST_NOTES);
    let sent = SentNotes::new(capacity);
    ports.set_final_call(room(sent.max_releases()));
    sent
}

/// Writes what ends what sounds into `out`: the output of a removed node, at the first
/// frame of its last block, or a removed wire, where the graph moves them up to the block's last
/// event.
pub(crate) fn releases(sent: &SentNotes, out: &mut EventWriter<'_>) {
    sent.releases(|off| out.push_at(Samples::ZERO, off).is_ok());
}
