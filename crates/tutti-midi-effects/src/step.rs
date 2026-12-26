//! [`StepClock`]: the frames of the steps of an arpeggiator or a note repeat.

use core::ops::Range;

use tutti_timeline::{Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz, SampleRate};

/// The fewest frames between two steps of a [`StepClock`], which bounds the steps of a block.
///
/// A faster rate, or a shorter beat division, steps at this distance.
pub const MIN_STEP: u64 = 64;

/// A step this far past a frame is on it.
const TOLERANCE: f64 = 1e-6;

/// What the steps of a [`StepClock`] are counted by.
///
/// See [`StepClock`] for an example.
#[derive(Clone, Copy, Debug)]
pub enum StepTiming<'a> {
    /// A rate in steps a second, at the rate of the frames.
    Free {
        /// The steps a second. Zero or less gives the first step alone.
        rate: Hz,
        /// The rate of the frames.
        sample_rate: SampleRate,
    },
    /// The grid lines of a transport: no step while it is stopped.
    Synced {
        /// The transport in force for the frames asked about.
        transport: &'a Transport,
        /// The length of one step in beats.
        division: BeatDuration,
    },
}

impl StepTiming<'_> {
    /// Returns whether steps come: always when free, and while the transport plays when synced.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::StepTiming;
    /// use tutti_units::{Hz, SampleRate};
    ///
    /// let free = StepTiming::Free { rate: Hz::new(8.0), sample_rate: SampleRate::HZ_48000 };
    /// assert!(free.is_running());
    /// ```
    #[must_use]
    pub fn is_running(&self) -> bool {
        match self {
            Self::Free { .. } => true,
            Self::Synced { transport, .. } => {
                matches!(transport.playback(), Playback::Playing { .. })
            }
        }
    }
}

/// One step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// The frame it falls on.
    pub at: Frame,
    /// Its place in the sequence.
    ///
    /// When free, the number of steps since the clock was [restarted](StepClock::restart). When
    /// synced, the number of its grid line counted from beat 0, so one place in the song has one
    /// index wherever playback came from.
    pub index: i64,
    /// The frames to the step after it, as the rate or the transport has them now.
    pub length: u64,
}

/// Gives the frames of the steps of an arpeggiator or a note repeat, one at a time.
///
/// A *frame* is one sample time of the audio. Free, the first step is on the frame the clock was
/// restarted at, and each one after it a period later, in fractions of a frame, so the rate does
/// not drift. Synced, the steps are the frames of [`Transport::next_grid_frame`].
///
/// Either way two steps are at least [`MIN_STEP`] frames apart, so a span of `n` frames has at most
/// `n / MIN_STEP + 1` steps.
///
/// # Examples
///
/// A hundred steps a second at 48 kHz is one every 480 frames:
///
/// ```
/// use tutti_midi_effects::{StepClock, StepTiming};
/// use tutti_units::{Frame, Hz, SampleRate};
///
/// let timing = StepTiming::Free { rate: Hz::new(100.0), sample_rate: SampleRate::HZ_48000 };
/// let mut clock = StepClock::new();
/// clock.restart(Some(Frame::new(10)));
/// let mut frames = Vec::new();
/// while let Some(step) = clock.next_step(timing, Frame::new(0)..Frame::new(1_000)) {
///     frames.push(step.at.get());
/// }
/// assert_eq!(frames, [10, 490, 970]);
/// ```
#[derive(Clone, Debug, Default)]
pub struct StepClock {
    /// Free: the frame of step 0.
    anchor: Option<Frame>,
    /// Free: the exact frame of the step before.
    last: Option<f64>,
    /// Free: the steps since the restart.
    taken: i64,
    /// Synced: the frame of the step before.
    last_line: Option<u64>,
}

impl StepClock {
    /// Returns a clock with no step behind it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{StepClock, StepTiming};
    /// use tutti_units::{Frame, Hz, SampleRate};
    ///
    /// let timing = StepTiming::Free { rate: Hz::new(8.0), sample_rate: SampleRate::HZ_48000 };
    /// let first = StepClock::new().next_step(timing, Frame::new(100)..Frame::new(200)).unwrap();
    /// assert_eq!((first.at.get(), first.index, first.length), (100, 0, 6_000));
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            anchor: None,
            last: None,
            taken: 0,
            last_line: None,
        }
    }

    /// Starts the free sequence again, with its step 0 at `at`.
    ///
    /// With `None`, step 0 is at the start of the next span asked about. A synced clock takes its
    /// places from the transport and does not change.
    ///
    /// See [`StepClock`] for an example.
    pub fn restart(&mut self, at: Option<Frame>) {
        self.anchor = at;
        self.last = None;
        self.taken = 0;
    }

    /// Forgets the step before, after a jump of the transport.
    ///
    /// The grid line that the position jumped to is then a step, however close the last one was.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::StepClock;
    ///
    /// let mut clock = StepClock::new();
    /// // The transport has jumped: the next grid line is a step, however close.
    /// clock.jumped();
    /// ```
    pub fn jumped(&mut self) {
        self.last_line = None;
    }

    /// Returns the first step in `span` not given yet, or `None` when `span` has no more.
    ///
    /// See [`StepClock`] for an example.
    pub fn next_step(&mut self, timing: StepTiming<'_>, span: Range<Frame>) -> Option<Step> {
        match timing {
            StepTiming::Free { rate, sample_rate } => self.free(rate, sample_rate, span),
            StepTiming::Synced {
                transport,
                division,
            } => self.line(transport, division, timing, span),
        }
    }

    fn free(&mut self, rate: Hz, sample_rate: SampleRate, span: Range<Frame>) -> Option<Step> {
        let period = if rate.get() > 0.0 {
            (sample_rate.get() / rate.get()).max(MIN_STEP as f64)
        } else {
            f64::INFINITY
        };
        let start = span.start.get() as f64;
        let exact = match self.last {
            Some(last) => last + period,
            None => self.anchor.map_or(start, |at| at.get() as f64),
        }
        .max(start);
        // The cast saturates, so an infinite period is past every span.
        let whole = exact as u64;
        let at = if exact - whole as f64 > TOLERANCE {
            whole.saturating_add(1)
        } else {
            whole
        };
        if at >= span.end.get() {
            return None;
        }
        self.last = Some(exact);
        let index = self.taken;
        self.taken = self.taken.wrapping_add(1);
        Some(Step {
            at: Frame::new(at),
            index,
            length: (period + 0.5) as u64,
        })
    }

    fn line(
        &mut self,
        transport: &Transport,
        division: BeatDuration,
        timing: StepTiming<'_>,
        span: Range<Frame>,
    ) -> Option<Step> {
        if !timing.is_running() {
            return None;
        }
        let mut from = span.start.get();
        if let Some(last) = self.last_line {
            from = from.max(last.saturating_add(MIN_STEP));
        }
        let at = transport.next_grid_frame(division, Frame::new(from))?;
        if at >= span.end {
            return None;
        }
        self.last_line = Some(at.get());
        let lines = transport.position_at(at).beat.get() / division.get();
        // The nearest line: the frame of one reads its beat or less than a frame past it.
        let below = lines as i64;
        let below = if (below as f64) > lines {
            below - 1
        } else {
            below
        };
        let index = if lines - below as f64 >= 0.5 {
            below + 1
        } else {
            below
        };
        let length = match transport.next_grid_frame(division, Frame::new(at.get() + 1)) {
            Some(next) => next.get() - at.get(),
            None => transport
                .frames_per_beat_at(at)
                .map_or(MIN_STEP, |beat| (beat.get() * division.get() + 0.5) as u64),
        };
        Some(Step { at, index, length })
    }
}
