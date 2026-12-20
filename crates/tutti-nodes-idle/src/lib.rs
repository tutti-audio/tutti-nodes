#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![no_std]

use tutti_units::{Db, Frame, Samples, Tail};

/// Counts the frames an input has been silent against a node's tail, and says when the node has
/// rung out.
///
/// A node calls [`after`](Self::after) once per block with whether its input was silent in it, and
/// reports idle (`Io::report_idle`) when it returns `true`.
///
/// ```
/// use tutti_nodes_idle::RingOut;
/// use tutti_units::{Samples, Tail};
///
/// let mut ring = RingOut::new(Tail::Finite(Samples::new(100)));
/// assert!(!ring.after(true, Samples::new(64)));
/// assert!(ring.after(true, Samples::new(64)));
/// assert!(!ring.after(false, Samples::new(64)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingOut {
    tail: Tail,
    silent: usize,
}

impl RingOut {
    /// A count that starts at no silent frames, against `tail`.
    #[must_use]
    pub const fn new(tail: Tail) -> Self {
        Self { tail, silent: 0 }
    }

    /// Measures the count against `tail` from now on, for a node whose tail follows its controls.
    /// The count is kept.
    pub const fn set_tail(&mut self, tail: Tail) {
        self.tail = tail;
    }

    /// Counts a block of `frames` frames and returns whether the node has rung out: its input has
    /// been silent for at least the tail.
    ///
    /// A block with sound (`input_silent` false) starts the count again and returns `false`. With
    /// [`Tail::None`] the first silent block returns `true`. With [`Tail::Unbounded`] and
    /// [`Tail::Unknown`] it never does, because an unknown tail is no evidence of a short one.
    pub const fn after(&mut self, input_silent: bool, frames: Samples) -> bool {
        if !input_silent {
            self.silent = 0;
            return false;
        }
        self.silent = self.silent.saturating_add(frames.get());
        match self.tail {
            Tail::None => true,
            Tail::Finite(tail) => self.silent >= tail.get(),
            Tail::Unbounded | Tail::Unknown => false,
        }
    }
}

/// The idle rule of a node: counts the frames its inputs have been silent against its tail, says
/// when to report idle, clears the node's state in that call, and says when the next call is the
/// first after a report.
///
/// A node whose output rings after its input stops calls [`resumed`](Self::resumed) once at the
/// start of a block, and [`rest`](Self::rest) once at its end. Honouring a report and dropping it
/// then give the same bits: `rest` takes the clearing of the state as an argument, so a report
/// never leaves a state behind, and `resumed` is `true` for the call that follows a report, which
/// jumps the node's smoothing to its controls' values, as the calls the renderer skipped would
/// have let it finish.
///
/// A node that has reported idle stays idle through the silent calls that follow: while the last
/// call reported, [`set_tail`](Self::set_tail) does nothing. A tail asked again after a cell moved
/// could be longer than the silence counted so far, and a node that rang again in a call the
/// renderer does not skip would differ from the skipped one. A call with sound ends the latch, and
/// the tail the node sets in the next silent call applies from then on.
///
/// ```
/// use tutti_nodes_idle::Idle;
/// use tutti_units::{Samples, Tail};
///
/// let mut idle = Idle::new(Tail::None);
/// let mut cleared = false;
/// assert!(!idle.resumed());
/// assert!(idle.rest(true, Samples::new(64), || cleared = true));
/// assert!(cleared);
/// assert!(idle.resumed());
/// assert!(!idle.resumed());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    ring: RingOut,
    reported: bool,
    latched: bool,
    /// Whether the last report was the runner's rest and not a ring-out that cleared the state.
    kept: bool,
    next: u64,
}

impl Idle {
    /// How far down a ring-out is followed before a node reports idle: 120 dB, below the
    /// resolution of an `f32` sample of full scale, so that the report cuts nothing a listener or
    /// a downstream node could tell from silence. A node asks its dsp type for the tail to it.
    pub const FLOOR: Db = Db::new(-120.0);

    /// A ring-out the dsp states to 60 dB down (`TAIL_FLOOR`), counted to [`FLOOR`](Self::FLOOR),
    /// 120 dB down: a geometric decay falls by the same number of decibels in each step, so it takes
    /// twice the steps to fall twice as far. A tail that is not a finite count is returned as it is.
    /// A dsp type that takes the floor is asked for [`FLOOR`](Self::FLOOR) and does not need this.
    #[must_use]
    pub const fn from_60_db(tail: Tail) -> Tail {
        match tail {
            Tail::Finite(frames) => Tail::Finite(Samples::new(frames.get().saturating_mul(2))),
            other => other,
        }
    }

    /// A rule that has not reported, against `tail`.
    #[must_use]
    pub const fn new(tail: Tail) -> Self {
        Self {
            ring: RingOut::new(tail),
            reported: false,
            latched: false,
            kept: false,
            next: 0,
        }
    }

    /// Measures the count against `tail` from now on, for a node whose tail follows its controls.
    /// The count is kept. It does nothing while the last call reported idle, so a report is never
    /// taken back by a tail that grew after it.
    pub const fn set_tail(&mut self, tail: Tail) {
        if !self.latched {
            self.ring.set_tail(tail);
        }
    }

    /// Whether the last call reported idle, so this one is the first after a skip; it answers
    /// `true` once per report.
    pub const fn resumed(&mut self) -> bool {
        core::mem::replace(&mut self.reported, false)
    }

    /// The frames the renderer skipped before this call: the call starts at graph output frame
    /// `first` and is `frames` long. It is the distance from the end of the last call when
    /// that call reported idle, and 0 otherwise (a node that was called on every block was skipped
    /// for none). A node whose oscillator runs with the frames moves it on by this many when it
    /// resumes. Call it once per block, before [`rest`](Self::rest).
    pub fn skipped(&mut self, first: Frame, frames: Samples) -> Samples {
        self.gap(first, frames, self.latched)
    }

    /// The frames the renderer skipped before this call, as [`skipped`](Self::skipped) counts them,
    /// for a report that [`rest_at`](Self::rest_at) made because the runner was at rest: the state
    /// was not cleared, so a runner with an `advance(Samples)` moves its phase on by this many. After
    /// a report that cleared the state (a ring-out) it is zero, as the clearing put the phase at its
    /// start. Call it once per block, before [`rest_at`](Self::rest_at), in place of `skipped`.
    pub fn skipped_at_rest(&mut self, first: Frame, frames: Samples) -> Samples {
        self.gap(first, frames, self.latched && self.kept)
    }

    fn gap(&mut self, first: Frame, frames: Samples, skipped: bool) -> Samples {
        let first = first.get();
        let gap = if skipped {
            first.saturating_sub(self.next)
        } else {
            0
        };
        self.next = first.saturating_add(frames.get() as u64);
        Samples::new(usize::try_from(gap).unwrap_or(usize::MAX))
    }

    /// Counts a block of `frames` frames that was `quiet` (the signal and every control input
    /// silent) and returns whether the node reports idle. When it does it has called `clear`
    /// first, and the node reports on its `Io`.
    pub fn rest(&mut self, quiet: bool, frames: Samples, clear: impl FnOnce()) -> bool {
        let rung_out = self.ring.after(quiet, frames);
        self.latched = rung_out;
        if rung_out {
            clear();
            self.reported = true;
        }
        rung_out
    }

    /// As [`rest`](Self::rest), for a runner that says itself when one more frame of silence would
    /// change no state (`is_at_rest` of the dsp's dynamics runners). The call reports when the
    /// ring-out of the tail has run, after `clear`, or, if it has not, when `quiet` and `at_rest`
    /// returns `true`: the state is not cleared then, because the runner rests where the silence
    /// leaves it, which a clear would move. A node whose rest is not where its clear puts it sets
    /// [`Tail::Unknown`], so that only the runner's word reports; one that rests at the clear sets
    /// the tail, which reports before a runner that only reaches its rest at the smallest floats.
    ///
    /// `runner` is the node's dsp runner: `at_rest` reads it and `clear` clears it, which two
    /// closures over the one runner could not do together. `at_rest` is asked only in a quiet call whose tail has not run out, and not again while the
    /// last call reported on it: a report is never taken back, as with [`rest`](Self::rest). A
    /// runner that has an `advance` is moved on by [`skipped_at_rest`](Self::skipped_at_rest).
    pub fn rest_at<R>(
        &mut self,
        quiet: bool,
        frames: Samples,
        runner: &mut R,
        at_rest: impl FnOnce(&R) -> bool,
        clear: impl FnOnce(&mut R),
    ) -> bool {
        if quiet && self.latched && self.kept {
            self.reported = true;
            return true;
        }
        if self.rest(quiet, frames, || clear(runner)) {
            return true;
        }
        self.kept = quiet && at_rest(runner);
        self.latched = self.kept;
        self.reported |= self.kept;
        self.kept
    }
}
