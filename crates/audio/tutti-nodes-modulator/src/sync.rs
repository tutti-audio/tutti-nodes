//! The rate of a modulator: a cell in hertz, or the song position of a published transport.

use arc_lend::Publisher;
use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_nodes_control::{
    GridCell, Published, SongLock, transport_grid_cycles, transport_runs_evenly,
};
use tutti_param::Param;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Frame, Hz, SampleRate, Samples};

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
    lock: SongLock,
    rate: SampleRate,
}

/// Where the song is at a frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place {
    /// The cycles that have passed there.
    pub(crate) cycles: f64,
    /// The rate the song passes them at: 0 while it is stopped.
    pub(crate) speed: Hz,
    /// Whether the wave, run on at the speed of the frame before, is elsewhere.
    pub(crate) jumped: bool,
}

impl Song {
    pub(crate) fn new(
        transport: &Publisher<Transport>,
        division: Param<BeatDuration>,
        rate: SampleRate,
        cx: &mut PrepareContext<'_>,
    ) -> Self {
        Self {
            transport: Published::new(transport, cx),
            division,
            length: None,
            lock: SongLock::new(),
            rate,
        }
    }

    /// Whether the cell holds another length than the one last read, which wakes a skipped node:
    /// the node keeps the length it has read until the next grid point, so it has to be called
    /// where the cell is written.
    pub(crate) fn written(&self) -> bool {
        self.length
            .is_some_and(|read| read.get().to_bits() != self.division.load().get().to_bits())
    }

    /// Whether the transport was published since it was last read.
    pub(crate) fn published(&mut self) -> bool {
        self.transport.written()
    }

    /// Whether the node may be skipped: see [`transport_runs_evenly`].
    pub(crate) fn runs_evenly(&mut self) -> bool {
        self.transport.read(transport_runs_evenly)
    }

    /// The cycles that have passed at `frame`, for a wave that starts there.
    pub(crate) fn cycles_at(&mut self, frame: Frame) -> f64 {
        let length = *self.length.get_or_insert_with(|| self.division.load());
        self.transport
            .read(|transport| transport_grid_cycles(transport, length, frame).0)
    }

    /// The wave ran `frames` frames without the node being called.
    pub(crate) fn advance(&mut self, frames: Samples) {
        self.lock.advance(frames);
    }

    /// Calls `each` for every frame of `cell`, in a call whose first frame is `first`, with the
    /// frame in the block and the song's place there. The wave is taken to run each frame.
    pub(crate) fn play(
        &mut self,
        first: Frame,
        cell: &GridCell,
        mut each: impl FnMut(Range<usize>, Place),
    ) {
        let length = match self.length {
            Some(length) if !cell.on_grid => length,
            _ => *self.length.insert(self.division.load()),
        };
        let (lock, rate) = (&mut self.lock, self.rate.get());
        self.transport.read(|transport| {
            for frame in cell.range.clone() {
                let at = Frame::new(first.get() + frame as u64);
                let (cycles, speed) = transport_grid_cycles(transport, length, at);
                let jumped = lock.follow(cycles, speed.get() / rate);
                each(
                    frame..frame + 1,
                    Place {
                        cycles,
                        speed,
                        jumped,
                    },
                );
            }
        });
    }
}
