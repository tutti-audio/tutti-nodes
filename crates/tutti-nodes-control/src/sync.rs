//! The speed of a wave or sweep that runs free, or is locked to a song.
//!
//! An effect such as a tremolo has a slow wave. Its speed is either a number in hertz, or a number
//! of beats per cycle on a transport. A node keeps a [`Rate`] as it was built, and a synced
//! processor reads a [`Song`] to get the [`Place`] of its wave on each frame.

use crate::{
    GridCell, SongLock, SyncedTransport, TransportRateError, TransportSource,
    transport_grid_cycles, transport_grid_position, transport_runs_evenly,
};
use core::ops::Range;
use tutti_graph_node::PrepareContext;
use tutti_param::Param;
use tutti_rt_metrics::SharedCounterWriter;
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// Where the speed of a wave or sweep comes from.
#[derive(Debug)]
pub enum Rate {
    /// A knob in cycles per second.
    Hertz(Param<Hz>),
    /// A transport, a knob for the beats in a cycle, and the count of what the node did not follow.
    ///
    /// [`Song::new`] takes the three.
    Beats(
        TransportSource,
        Param<BeatDuration>,
        SharedCounterWriter<Losses>,
    ),
}

/// The song position from which a synced processor places its wave or sweep.
///
/// # Examples
///
/// A cycle per beat at 120 beats per minute, so two cycles a second:
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::{GridCell, sync::Song};
/// use tutti_param::Param;
/// use tutti_rt_metrics::shared_counter;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
///     .unwrap();
/// let publisher = Publisher::new(playing);
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// let beats = Param::new(BeatDuration::new(1.0));
/// let (counter, _losses) = shared_counter();
/// let mut song = Song::new(&publisher, beats, counter, &mut cx)?;
///
/// assert_eq!(song.cycles_at(Frame::new(36_000)), 1.5);
/// assert_eq!(song.rate_at(Frame::new(36_000), true), Hz::new(2.0));
///
/// // Each frame of a stretch: the song's place there.
/// let cell = GridCell { range: 0..2, on_grid: true };
/// let mut places = Vec::new();
/// song.play(Frame::new(24_000), &cell, |_, place| places.push(place.cycles));
/// assert_eq!(places[0], 1.0);
/// # Ok::<(), tutti_nodes_control::TransportRateError>(())
/// ```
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

/// Where the song is on one frame.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// The cycles that have passed there.
    pub cycles: f64,
    /// The speed the song passes them at, 0 while it is stopped.
    pub speed: Hz,
    /// Whether the wave, run on at the last frame's speed, is somewhere else.
    pub jumped: bool,
}

/// The block of `frame` alone.
fn only(frame: Frame) -> Range<Frame> {
    frame..frame + Samples::new(1)
}

impl Song {
    /// Reads the song of `transport`, with `division` beats to a cycle, for the graph `cx`
    /// prepares.
    ///
    /// What the node does not follow is counted in `transport_losses`, as
    /// [`SyncedTransport::new`] does. Call it from `prepare`.
    ///
    /// # Errors
    ///
    /// Returns [`TransportRateError`] if the transport now counts frames at another sample rate
    /// than the graph's.
    ///
    /// See [`Song`] for an example.
    pub fn new(
        transport: impl Into<TransportSource>,
        division: Param<BeatDuration>,
        transport_losses: SharedCounterWriter<Losses>,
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

    /// Returns the cycles per second the song passes at the tempo on `frame`.
    ///
    /// The beats of a cycle are read from the knob again if `on_grid` is true. A stopped transport
    /// gives the speed of the tempo where it stands. A cycle length that is not finite and above
    /// zero gives 0. A transport at the wrong sample rate gives the last answer.
    ///
    /// See [`Song`] for an example.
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

    /// Returns whether a sleeping node must be called for the block of `frames` frames at `first`.
    ///
    /// It must when the transport changed or the knob of the beats was written.
    ///
    /// ```
    /// use tutti_nodes_control::sync::Song;
    /// use tutti_units::{Frame, Samples};
    ///
    /// fn wakes(song: &mut Song, first: Frame, frames: Samples) -> bool {
    ///     song.wakes(first, frames)
    /// }
    /// ```
    pub fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.written()
    }

    /// Returns whether the node may sleep after the `frames` frames at `first`.
    ///
    /// See [`transport_runs_evenly`]. It also returns true while there is no transport to follow,
    /// at the wrong sample rate.
    ///
    /// # Panics
    ///
    /// In a debug build, panics if `frames` is 0.
    ///
    /// ```
    /// use tutti_nodes_control::sync::Song;
    /// use tutti_units::{Frame, Samples};
    ///
    /// fn may_sleep(song: &mut Song, first: Frame, frames: Samples) -> bool {
    ///     song.runs_evenly(first, frames)
    /// }
    /// ```
    pub fn runs_evenly(&mut self, first: Frame, frames: Samples) -> bool {
        let last = first + Samples::new(frames.get() - 1);
        self.transport.read(first..first + frames, |transport| {
            transport.is_none_or(|transport| transport_runs_evenly(transport.at(last)))
        })
    }

    /// Returns the cycles that have passed on `frame`, for a wave that starts there.
    ///
    /// With a transport at the wrong sample rate it returns where the wave has got to, or 0.
    /// See [`Song`] for an example.
    pub fn cycles_at(&mut self, frame: Frame) -> f64 {
        let length = self.length(true);
        let lock = &self.lock;
        self.transport
            .read(only(frame), |transport| match transport {
                Some(transport) => transport_grid_cycles(transport.at(frame), length, frame).0,
                None => lock.reached().unwrap_or(0.0),
            })
    }

    /// Moves the song position on by `frames` frames the wave ran while the node was not called.
    ///
    /// ```
    /// use tutti_nodes_control::sync::Song;
    /// use tutti_units::Samples;
    ///
    /// fn skipped(song: &mut Song, frames: Samples) {
    ///     song.advance(frames);
    /// }
    /// ```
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

    /// Calls `each` for every frame of `cell` with that frame and the song's [`Place`] there.
    ///
    /// `first` is the frame of the call's first frame, so `cell` counts from it. The wave is taken
    /// to move on each frame. With a transport at the wrong sample rate it runs on at its last
    /// speed.
    ///
    /// See [`Song`] for an example.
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
