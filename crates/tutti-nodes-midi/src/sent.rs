//! The final call of the nodes that pass their packets on: a [`Record`] and its Note Offs.

use tutti_graph_node::{Declaration, EventWriter};
use tutti_ump::sender::Record;
use tutti_units::Samples;

use crate::notes::MOST_NOTES;
use crate::stepped::final_call_rate;

/// The record of a node that keeps `capacity` notes, and its final call asked of `ports` with room
/// for its releases.
pub(crate) fn keep_for(ports: &mut Declaration, capacity: usize) -> Record {
    let capacity = capacity.min(MOST_NOTES);
    let sent = Record::new(capacity);
    ports.set_final_call(final_call_rate(sent.max_releases()));
    sent
}

/// Writes what ends what sounds into `out`: the output of a removed node, at the first
/// frame of its last block, or a removed wire, where the graph moves them up to the block's last
/// event.
pub(crate) fn write_releases(sent: &Record, out: &mut EventWriter<'_>) {
    sent.for_each_release(|off| out.push_at(Samples::ZERO, off).is_ok());
}
