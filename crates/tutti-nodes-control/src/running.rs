//! Bringing together what several processors run.

use tutti_graph_node::Running;
use tutti_rt_seqlock::Generation;
use tutti_units::Frame;

/// What a processor runs before it is given anything.
pub(crate) const NOTHING_RUN_YET: Running = Running {
    generation: Generation::new(0),
    since: Frame::ZERO,
};

/// Returns the later of two records: the higher number, and of one number the earlier frame.
pub(crate) fn later_running(a: Running, b: Running) -> Running {
    if a.generation == b.generation {
        if b.since < a.since { b } else { a }
    } else if b.generation.has_reached(a.generation) {
        b
    } else {
        a
    }
}
