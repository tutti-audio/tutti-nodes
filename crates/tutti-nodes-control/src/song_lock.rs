//! Keeping a free-running wave in step with a song.

use tutti_timeline::{Playback, Transport};

/// The cycles the arithmetic of a song position may be out by, on top of a frame's motion.
const DRIFT: f64 = 1.0e-9;

/// Notices when a song has jumped away from a wave that was following it.
///
/// A tempo-synced wave, such as a tremolo's, moves on by itself and is checked against the song on
/// every frame. While they agree it is left to run. After a seek or a loop it must be put where the
/// song is, and [`follow`](Self::follow) says so. A node then calls the oscillator's `locate`,
/// which glides there, where on other frames it calls `follow`, which does not glide.
///
/// A jump is a difference of more than two frames of motion from where the wave would be. A seek,
/// a loop, a new cycle length or another transport makes one.
///
/// # Examples
///
/// A wave that moves a quarter of a cycle per frame:
///
/// ```
/// use tutti_nodes_control::SongLock;
/// use tutti_units::Samples;
///
/// let mut lock = SongLock::new();
/// assert!(lock.follow(2.0, 0.25)); // the first frame: put it there
/// assert!(!lock.follow(2.25, 0.25)); // it is where it should be
///
/// // Two frames pass while the node sleeps.
/// lock.advance(Samples::new(2));
/// assert!(!lock.follow(3.0, 0.25));
///
/// assert!(lock.follow(0.5, 0.25)); // the song jumped back
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SongLock {
    /// The cycles at the frame the position was last counted from; `None` before the first.
    from: Option<f64>,
    /// The frames the wave has run since `from`.
    frames: u64,
    /// The cycles a frame the wave runs at.
    step: f64,
}

impl SongLock {
    /// Creates a lock for a wave that has not started.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            from: None,
            frames: 0,
            step: 0.0,
        }
    }

    /// Takes the next frame, on which the song is at `cycles` and the wave moves on by `step`.
    ///
    /// Returns whether the wave has to be put at `cycles` first.
    ///
    /// See [`SongLock`] for an example.
    pub fn follow(&mut self, cycles: f64, step: f64) -> bool {
        // Counted from the last place and not summed frame by frame, so that frames passed in one
        // [`advance`](Self::advance) and frames followed one at a time read the same place.
        let reached = self.reached();
        let jumped =
            reached.is_none_or(|reached| (cycles - reached).abs() > 2.0 * step.abs() + DRIFT);
        if jumped {
            (self.from, self.frames) = (Some(cycles), 0);
        } else if step.to_bits() != self.step.to_bits() {
            (self.from, self.frames) = (reached, 0);
        }
        self.step = step;
        self.frames = self.frames.saturating_add(1);
        jumped
    }

    /// Takes the next frame with no song to follow, and returns the wave's position and step there.
    ///
    /// The wave runs on at its last step. Returns `None` before the first [`follow`](Self::follow).
    ///
    /// ```
    /// use tutti_nodes_control::SongLock;
    ///
    /// let mut lock = SongLock::new();
    /// assert_eq!(lock.coast(), None);
    /// lock.follow(2.0, 0.25);
    /// assert_eq!(lock.coast(), Some((2.25, 0.25)));
    /// assert_eq!(lock.coast(), Some((2.5, 0.25)));
    /// ```
    pub fn coast(&mut self) -> Option<(f64, f64)> {
        let cycles = self.reached()?;
        self.frames = self.frames.saturating_add(1);
        Some((cycles, self.step))
    }

    /// Returns where the wave will be on its next frame, or `None` before the first
    /// [`follow`](Self::follow).
    #[must_use]
    pub fn reached(&self) -> Option<f64> {
        self.from.map(|from| from + self.step * self.frames as f64)
    }

    /// Moves the wave on by `frames` frames it ran while the node was not called.
    ///
    /// See [`SongLock`] for an example.
    pub fn advance(&mut self, frames: tutti_units::Samples) {
        self.frames = self.frames.saturating_add(frames.get() as u64);
    }
}

/// Returns whether a wave that follows `transport` can be left alone while its node sleeps.
///
/// It can while the transport is stopped, or plays at one tempo and one meter with no loop.
/// Otherwise the song does not move as a wave running at one speed does.
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_nodes_control::transport_runs_evenly;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::Transport;
/// use tutti_units::{Bpm, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let song = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// assert!(transport_runs_evenly(&song));
/// ```
#[must_use]
pub fn transport_runs_evenly(transport: &Transport) -> bool {
    matches!(transport.playback(), Playback::Stopped { .. })
        || (transport.tempo_map().constant_tempo().is_some()
            && transport.meter_map().changes().len() <= 1
            && transport.loop_region().is_none())
}
