//! What the speed of a wave or a sweep is given by: a cell in hertz, or the song position of a
//! published transport.
//!
//! A node holds a [`Rate`] as it was built, and a processor of a synced one reads the [`Song`] for
//! the [`Place`] of its wave or sweep on each frame.

use crate::{
    GridCell, SongLock, SyncedTransport, TransportRateError, transport_grid_cycles,
    transport_grid_position, transport_runs_evenly,
};
use arc_lend::Publisher;
use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounter;
use tutti_timeline::Transport;
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// What the rate of a wave or a sweep is given by.
#[derive(Debug)]
pub enum Rate {
    /// The cell of a speed in hertz.
    Hertz(Param<Hz>),
    /// The beats of a cycle on a published transport: the transport, the cell of the beats, and
    /// the count of what of the transport the node did not follow, which [`Song::new`] takes.
    Beats(
        Publisher<Transport>,
        Param<BeatDuration>,
        SharedCounter<Losses>,
    ),
}

/// The song position a synced node reads the place of its wave or sweep from.
#[derive(Debug)]
pub struct Song {
    transport: SyncedTransport,
    division: Param<BeatDuration>,
    /// The beats of a cycle as last read on the grid; `None` before the first call.
    length: Option<BeatDuration>,
    lock: SongLock,
    rate: SampleRate,
    /// The last answer of [`rate_at`](Self::rate_at) from a transport at the graph's rate.
    tempo_rate: Hz,
}

/// Where the song is at a frame.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// The cycles that have passed there.
    pub cycles: f64,
    /// The rate the song passes them at: 0 while it is stopped.
    pub speed: Hz,
    /// Whether the wave or sweep, run on at the speed of the frame before, is elsewhere.
    pub jumped: bool,
}

/// The block of `frame` alone.
fn only(frame: Frame) -> Range<Frame> {
    frame..frame + Samples::new(1)
}

impl Song {
    /// Reads the song position of `transport` for a node of the graph `cx` prepares, with cycles
    /// of the beats in `division`, and counts in `transport_losses` what the node does not follow,
    /// as [`SyncedTransport::new`] does. It is called from `prepare`.
    ///
    /// # Errors
    ///
    /// [`TransportRateError`] when the transport published now counts frames at another rate than
    /// the graph's.
    pub fn new(
        transport: &Publisher<Transport>,
        division: Param<BeatDuration>,
        transport_losses: SharedCounter<Losses>,
        cx: &mut PrepareContext<'_>,
    ) -> Result<Self, TransportRateError> {
        let rate = cx.config().sample_rate();
        Ok(Self {
            transport: SyncedTransport::new(transport, transport_losses, cx)?,
            division,
            length: None,
            lock: SongLock::new(),
            rate,
            tempo_rate: Hz::ZERO,
        })
    }

    /// Whether the cell holds another length than the one last read, which wakes a skipped node:
    /// the node keeps the length it has read until the next grid point, so it has to be called
    /// where the cell is written.
    fn written(&self) -> bool {
        self.length
            .is_some_and(|read| read.get().to_bits() != self.division.load().get().to_bits())
    }

    /// Returns the cycles a second the song passes while it plays at the tempo in force at
    /// `frame`: the beats a second there over the length of a cycle, which is read again where `on_grid`. A
    /// stopped transport has the rate of the place it stands on, so that a depth made from a rate
    /// is the one of that place. A length with no grid has no cycle and a rate of 0.
    pub fn rate_at(&mut self, frame: Frame, on_grid: bool) -> Hz {
        let length = self.length(on_grid);
        let tempo_rate = &mut self.tempo_rate;
        self.transport.read(only(frame), |transport| {
            let Some(transport) = transport.map(|transport| transport.at(frame)) else {
                return *tempo_rate;
            };
            *tempo_rate = if transport_grid_position(transport, length, frame).is_none() {
                Hz::ZERO
            } else {
                Hz::new(transport.position_at(frame).tempo.get() / 60.0 / length.get())
            };
            *tempo_rate
        })
    }

    /// Returns whether a skipped node has to be called for the block of `frames` frames at `first`: the
    /// transport changed or the cell was written.
    pub fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.written()
    }

    /// Returns whether the node may be skipped after the `frames` frames at `first`: see
    /// [`transport_runs_evenly`]. A wave or sweep that follows no transport runs on evenly.
    pub fn runs_evenly(&mut self, first: Frame, frames: Samples) -> bool {
        let last = first + Samples::new(frames.get() - 1);
        self.transport.read(first..first + frames, |transport| {
            transport.is_none_or(|transport| transport_runs_evenly(transport.at(last)))
        })
    }

    /// Returns the cycles that have passed at `frame`, for a wave or sweep that starts there.
    pub fn cycles_at(&mut self, frame: Frame) -> f64 {
        let length = self.length(true);
        let lock = &self.lock;
        self.transport
            .read(only(frame), |transport| match transport {
                Some(transport) => transport_grid_cycles(transport.at(frame), length, frame).0,
                None => lock.reached().unwrap_or(0.0),
            })
    }

    /// Moves the song position on by the `frames` frames the wave or sweep ran without the node
    /// being called.
    pub fn advance(&mut self, frames: Samples) {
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
    /// frame in the block and the song's place there. The wave or sweep is taken to run each frame.
    pub fn play(
        &mut self,
        first: Frame,
        cell: &GridCell,
        mut each: impl FnMut(Range<usize>, Place),
    ) {
        let length = self.length(cell.on_grid);
        let (lock, rate) = (&mut self.lock, self.rate.get());
        let at = |frame: usize| first + Samples::new(frame);
        let block = at(cell.range.start)..at(cell.range.end);
        self.transport.read(block, |transport| match transport {
            Some(transport) => {
                for frame in cell.range.clone() {
                    let at = at(frame);
                    let (cycles, speed) = transport_grid_cycles(transport.at(at), length, at);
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
            }
            None => {
                for frame in cell.range.clone() {
                    let (cycles, step) = lock.coast().unwrap_or_default();
                    each(
                        frame..frame + 1,
                        Place {
                            cycles,
                            speed: Hz::new(step * rate),
                            jumped: false,
                        },
                    );
                }
            }
        });
    }
}
