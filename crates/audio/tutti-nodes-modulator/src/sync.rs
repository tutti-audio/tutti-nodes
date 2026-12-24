//! The rate of a modulator: a cell in hertz, or the song position of a published transport.

use arc_lend::Publisher;
use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_nodes_control::{GridCell, Published, transport_grid_cycles};
use tutti_param::Param;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Frame, Hz};

/// What the rate of a node is given by.
#[derive(Debug)]
pub(crate) enum Rate {
    Hertz(Param<Hz>),
    Beats(Publisher<Transport>, Param<BeatDuration>),
}

/// The song position a synced modulator reads its wave's place from.
pub(crate) struct Song {
    transport: Published<Transport>,
    division: Param<BeatDuration>,
    /// The beats of a cycle as last read on the grid; `None` before the first call.
    length: Option<BeatDuration>,
}

impl Song {
    pub(crate) fn new(
        transport: &Publisher<Transport>,
        division: Param<BeatDuration>,
        cx: &mut PrepareContext<'_>,
    ) -> Self {
        Self {
            transport: Published::new(transport, cx),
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
    /// frame in the block, the cycles that have passed there and the rate they pass at.
    pub(crate) fn play(
        &mut self,
        first: Frame,
        cell: &GridCell,
        mut each: impl FnMut(Range<usize>, f64, Hz),
    ) {
        let length = match self.length {
            Some(length) if !cell.on_grid => length,
            _ => *self.length.insert(self.division.load()),
        };
        self.transport.read(|transport| {
            for frame in cell.range.clone() {
                let at = Frame::new(first.get() + frame as u64);
                let (cycles, rate) = transport_grid_cycles(transport, length, at);
                each(frame..frame + 1, cycles, rate);
            }
        });
    }
}
