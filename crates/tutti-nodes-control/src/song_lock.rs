//! [`SongLock`].

use tutti_timeline::{Playback, Transport};

/// The cycles the arithmetic of a song position may be out by, on top of a frame's motion.
const DRIFT: f64 = 1.0e-9;

/// Tells a wave that is put on the song's position at every frame apart from one the song has
/// jumped away from: it says at which frames the song is elsewhere than the wave was going.
///
/// A dsp oscillator is put on a position with no step by `locate`, which glides there, and with no
/// glide by `follow`. A node follows at every frame and locates only where this answers `true`:
/// where the song is more than two frames' motion from where the rate the wave runs at takes it
/// from where it was last counted, which a seek, a loop wrap, a length written or another transport
/// makes it.
///
/// ```
/// use tutti_nodes_control::SongLock;
/// use tutti_units::Samples;
///
/// let mut lock = SongLock::new();
/// // A wave that has not run is put where the song is.
/// assert!(lock.follow(2.0, 0.25));
/// assert!(!lock.follow(2.25, 0.25));
/// // Two frames pass that the node is not called for.
/// lock.advance(Samples::new(2));
/// assert!(!lock.follow(3.0, 0.25));
/// // The song jumps.
/// assert!(lock.follow(0.5, 0.25));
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
    /// A lock of a wave that has not run.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            from: None,
            frames: 0,
            step: 0.0,
        }
    }

    /// Takes the next frame the wave runs: the song is at `cycles` there, and the wave moves on by
    /// `step` cycles over it. Returns whether the wave has to be put at `cycles` first.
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

    /// Takes the next frame the wave runs with no song to follow: returns where the wave is there,
    /// running on at its last step, and that step; `None` before the first
    /// [`follow`](Self::follow).
    pub fn coast(&mut self) -> Option<(f64, f64)> {
        let cycles = self.reached()?;
        self.frames = self.frames.saturating_add(1);
        Some((cycles, self.step))
    }

    /// Where the wave is at the next frame it runs, at its last step; `None` before the first
    /// [`follow`](Self::follow).
    #[must_use]
    pub fn reached(&self) -> Option<f64> {
        self.from.map(|from| from + self.step * self.frames as f64)
    }

    /// The wave ran `frames` frames at its last step without the node being called.
    pub fn advance(&mut self, frames: tutti_units::Samples) {
        self.frames = self.frames.saturating_add(frames.get() as u64);
    }
}

/// Whether a wave that follows `transport` may be left alone over frames it is not called for:
/// `false` while it plays along a tempo or a meter that changes, or round a loop, since the song
/// then moves as a wave run on at one rate does not.
#[must_use]
pub fn transport_runs_evenly(transport: &Transport) -> bool {
    matches!(transport.playback(), Playback::Stopped { .. })
        || (transport.tempo_map().constant_tempo().is_some()
            && transport.meter_map().changes().len() <= 1
            && transport.loop_region().is_none())
}
