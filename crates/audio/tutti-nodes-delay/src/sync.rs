//! The sweep of a delay: a cell in hertz, or the song position of a published transport.

use arc_lend::Publisher;
use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_nodes_control::{
    GridCell, Published, SongLock, transport_grid_cycles, transport_grid_position,
    transport_runs_evenly,
};
use tutti_param::Param;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Frame, Hz, SampleRate, Samples};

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
    lock: SongLock,
    rate: SampleRate,
}

/// Where the song is at a frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place {
    /// The cycles that have passed there.
    pub(crate) cycles: f64,
    /// The cycles a second the song passes them at: 0 while it is stopped.
    pub(crate) speed: f64,
    /// Whether the sweep, run on at the speed of the frame before, is elsewhere.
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

    /// The cycles a second the song passes while it plays at the tempo in force at `frame`: the
    /// beats a second there over the length of a cycle, which is read again where `on_grid`. A
    /// stopped transport has the rate of the place it stands on, so that a depth made from a rate
    /// is the one of that place. A length with no grid has no cycle and a rate of 0.
    pub(crate) fn rate_at(&mut self, frame: Frame, on_grid: bool) -> Hz {
        let length = self.length(on_grid);
        self.transport.read(|transport| {
            if transport_grid_position(transport, length, frame).is_none() {
                return Hz::ZERO;
            }
            Hz::new(transport.position_at(frame).tempo.get() / 60.0 / length.get())
        })
    }

    /// Whether the transport was published since it was last read.
    pub(crate) fn published(&mut self) -> bool {
        self.transport.written()
    }

    /// Whether the node may be skipped: see [`transport_runs_evenly`].
    pub(crate) fn runs_evenly(&mut self) -> bool {
        self.transport.read(transport_runs_evenly)
    }

    /// The cycles that have passed at `frame`, for a sweep that starts there.
    pub(crate) fn cycles_at(&mut self, frame: Frame) -> f64 {
        let length = self.length(true);
        self.transport
            .read(|transport| transport_grid_cycles(transport, length, frame).0)
    }

    /// The sweep ran `frames` frames without the node being called.
    pub(crate) fn advance(&mut self, frames: Samples) {
        self.lock.advance(frames);
    }

    /// The beats of a cycle, read from the cell where `on_grid` and at the first call.
    fn length(&mut self, on_grid: bool) -> BeatDuration {
        match self.length {
            Some(length) if !on_grid => length,
            _ => *self.length.insert(self.division.load()),
        }
    }

    /// Calls `each` for every frame of `cell`, in a call whose first frame is `first`, with the
    /// frame in the block and the song's place there. The sweep is taken to run each frame.
    pub(crate) fn play(
        &mut self,
        first: Frame,
        cell: &GridCell,
        mut each: impl FnMut(Range<usize>, Place),
    ) {
        let length = self.length(cell.on_grid);
        let (lock, rate) = (&mut self.lock, self.rate.get());
        self.transport.read(|transport| {
            for frame in cell.range.clone() {
                let at = Frame::new(first.get() + frame as u64);
                let (cycles, speed) = transport_grid_cycles(transport, length, at);
                let speed = speed.get();
                let jumped = lock.follow(cycles, speed / rate);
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
