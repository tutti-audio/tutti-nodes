//! The sweep of a delay: a cell in hertz, or the song position of a published transport.

use arc_lend::Publisher;
use core::ops::Range;
use tutti_nodes_control::{GridCell, Published};
use tutti_param::Param;
use tutti_timeline::{Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz};

/// What the rate of a sweep is given by.
#[derive(Debug)]
pub(crate) enum Rate {
    Hertz(Param<Hz>),
    Beats(Publisher<Transport>, Param<BeatDuration>),
}

/// The song position a synced delay reads its sweep's place from.
pub(crate) struct Song {
    transport: Published<Transport>,
    division: Param<BeatDuration>,
    /// The beats of a cycle as last read on the grid; `None` before the first call.
    length: Option<BeatDuration>,
}

impl Song {
    pub(crate) fn new(transport: &Publisher<Transport>, division: Param<BeatDuration>) -> Self {
        Self {
            transport: Published::new(transport.reader()),
            division,
            length: None,
        }
    }

    /// Whether the cell holds another length than the one last read, which wakes a skipped node:
    /// the node keeps the length it has read until the next grid point, so it has to be called
    /// where the cell is written.
    pub(crate) fn written(&self) -> bool {
        self.length
            .is_some_and(|read| read.get().to_bits() != self.division.load().get().to_bits())
    }

    /// Calls `each` for every frame of `cell`, in a call whose first frame is `first`, with the
    /// frame in the block and the cycles that have passed there.
    pub(crate) fn play(
        &mut self,
        first: Frame,
        cell: &GridCell,
        mut each: impl FnMut(Range<usize>, f64),
    ) {
        let length = match self.length {
            Some(length) if !cell.on_grid => length,
            _ => *self.length.insert(self.division.load()),
        };
        self.transport.read(|transport| {
            for frame in cell.range.clone() {
                let at = Frame::new(first.get() + frame as u64);
                each(frame..frame + 1, cycles_at(transport, at, length));
            }
        });
    }
}

/// The cycles of `length` beats that have passed at `frame`.
///
/// A cycle is a span of the transport's grid of `length`: its index is the line in force and the
/// rest the fraction past it, so the cycles are whole on a line's frame. A length that is not above
/// zero and finite has no grid, and no cycle.
fn cycles_at(transport: &Transport, frame: Frame, length: BeatDuration) -> f64 {
    // While playing the reading is the frame's, which is whole on the frames lines fall on; a
    // stopped transport stays on its beat.
    let at = match transport.playback() {
        Playback::Playing { .. } => transport.grid_position_at(length, frame),
        Playback::Stopped { .. } => {
            transport.grid_position_of(length, transport.position_at(frame).beat)
        }
    };
    at.map_or(0.0, |at| at.index as f64 + at.fraction)
}
