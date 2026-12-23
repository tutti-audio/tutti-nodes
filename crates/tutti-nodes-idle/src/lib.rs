#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![no_std]

use tutti_units::{Db, Frame, Samples, Tail};

/// Counts the frames an input has been silent against a node's tail, and says when the node has
/// rung out.
///
/// Only frames counted under a figure that covers them count. A figure that
/// [`set_tail`](Self::set_tail) states after [`Tail::Unknown`] or [`Tail::Unbounded`], or that is
/// shorter than the one before, says nothing about the frames already counted: the count starts
/// again after the block that follows the statement, which is the block the figure was asked at the
/// end of and whose state may have moved until then. A figure that grows keeps the count, which is
/// then measured against the longer figure.
///
/// A node calls [`count_block`](Self::count_block) once per block with whether its input was silent in it, and
/// reports idle (`Io::report_idle`) when it returns `true`.
///
/// ```
/// use tutti_nodes_idle::RingOut;
/// use tutti_units::{Samples, Tail};
///
/// let mut ring = RingOut::new(Tail::Finite(Samples::new(100)));
/// assert!(!ring.count_block(true, Samples::new(64)));
/// assert!(ring.count_block(true, Samples::new(64)));
/// assert!(!ring.count_block(false, Samples::new(64)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingOut {
    tail: Tail,
    silent: usize,
    /// Whether [`set_tail`](Self::set_tail) has stated a figure.
    stated: bool,
    /// Whether the next silent block is not counted.
    skip_next: bool,
}

impl RingOut {
    /// A count that starts at no silent frames, against `tail`.
    #[must_use]
    pub const fn new(tail: Tail) -> Self {
        Self {
            tail,
            silent: 0,
            stated: false,
            skip_next: false,
        }
    }

    /// Measures the count against `tail` from now on, for a node whose tail follows its controls.
    /// Call it before [`count_block`](Self::count_block) for the block at whose end `tail` was asked.
    ///
    /// The count is kept when `tail` covers it: the same figure, a longer one, or
    /// [`Tail::Unbounded`] or [`Tail::Unknown`], which report nothing. A finite figure after one of
    /// those two, or a shorter figure, starts the count at 0, and if any silence was counted or any
    /// figure stated before, the next silent block is not counted.
    pub const fn set_tail(&mut self, tail: Tail) {
        let covered = match (self.tail, tail) {
            (Tail::Finite(old), Tail::Finite(new)) => new.get() >= old.get(),
            (Tail::Unbounded | Tail::Unknown, Tail::Finite(_) | Tail::None) => false,
            (Tail::Finite(old), Tail::None) => old.get() == 0,
            _ => true,
        };
        if !covered && (self.stated || self.silent > 0) {
            self.silent = 0;
            self.skip_next = true;
        }
        self.tail = tail;
        self.stated = true;
    }

    /// Counts a block of `frames` frames and returns whether the node has rung out: its input has
    /// been silent for at least the tail.
    ///
    /// A block with sound (`input_silent` false) starts the count again and returns `false`. With
    /// [`Tail::None`] the first silent block returns `true`. With [`Tail::Unbounded`] and
    /// [`Tail::Unknown`] it never does, because an unknown tail is no evidence of a short one.
    pub const fn count_block(&mut self, input_silent: bool, frames: Samples) -> bool {
        if !input_silent {
            self.silent = 0;
            self.skip_next = false;
            return false;
        }
        if self.skip_next {
            self.skip_next = false;
        } else {
            self.silent = self.silent.saturating_add(frames.get());
        }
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
/// A node calls [`start_block`](Self::start_block) once at the start of a block and [`rest`](Self::rest)
/// once at its end. Honouring a report and dropping it then give the same bits: `rest` takes the
/// clearing of the state as an argument, so a report never leaves a state behind, and what silence
/// does move is moved on by the skipped frames. A node that must know its state is clear asks
/// [`take_resumed`](Self::take_resumed), which is `true` for the call that follows a report.
///
/// Before its first call a node was skipped from graph output frame 0: a node whose state counts
/// frames asks [`start_block`](Self::start_block) for them.
///
/// A node is also called after a report when a cell it reads was written (`Processor::wakes`). It
/// moves its state on by the frames skipped, on the values it had, and only then reads its cells,
/// so it does what a node called all along does. A report stands through such a call, the next
/// frames skipped being those after it, unless the node says [`end_report`](Self::end_report): a value it
/// applied leaves something for silence to do. And a node whose clear would cut a ramp short says
/// [`set_ramping`](Self::set_ramping).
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
/// assert!(!idle.take_resumed());
/// assert!(idle.rest(true, Samples::new(64), || cleared = true));
/// assert!(cleared);
/// assert!(idle.take_resumed());
/// assert!(!idle.take_resumed());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    ring: RingOut,
    reported: bool,
    latched: bool,
    /// The graph output frame the last call ended at; `None` before the first.
    next: Option<u64>,
    /// Whether a report ended for a value that moved: the runner rests by its own word alone.
    rechecking: bool,
    /// Whether the next rest finds a ramp a clear would cut short.
    ramping: bool,
}

impl Idle {
    /// How far down a ring-out is followed before a node reports idle: 120 dB, below the
    /// resolution of an `f32` sample of full scale, so that the report cuts nothing a listener or
    /// a downstream node could tell from silence. A node asks its dsp type for the tail to it.
    pub const FLOOR: Db = Db::new(-120.0);

    /// A rule that has not reported, against `tail`.
    #[must_use]
    pub const fn new(tail: Tail) -> Self {
        Self {
            ring: RingOut::new(tail),
            reported: false,
            latched: false,
            next: None,
            rechecking: false,
            ramping: false,
        }
    }

    /// Measures the count against `tail` from now on, for a node whose tail follows its controls,
    /// as [`RingOut::set_tail`] does: the count is kept by a figure that covers it and starts again
    /// otherwise. It does nothing while the last call reported idle, so a report is never taken back
    /// by a tail that grew after it.
    ///
    /// A node whose state moves with its signal, and whose dsp answers [`Tail::Unknown`] while it
    /// does, states [`Tail::Unknown`] after [`rest`](Self::rest) in a call with sound, so that the
    /// first silent call's figure counts from its end.
    pub const fn set_tail(&mut self, tail: Tail) {
        if !self.latched {
            self.ring.set_tail(tail);
        }
    }

    /// Whether the last call reported idle, so this one is the first after a skip; it answers
    /// `true` once per report. A node that calls [`start_block`](Self::start_block) first is answered `true`
    /// for a first call past frame 0 as well.
    pub const fn take_resumed(&mut self) -> bool {
        core::mem::replace(&mut self.reported, false)
    }

    /// Whether no call has been made yet, so this is the node's first. Ask it before
    /// [`start_block`](Self::start_block), which counts the call.
    ///
    /// A node first called past graph frame 0 takes its cells at once: the values it was prepared
    /// with are from before the frames it was not there for.
    #[must_use]
    pub const fn is_first_call(&self) -> bool {
        self.next.is_none()
    }

    /// Ends the report the last call left, after a call the renderer woke the node in read a value
    /// that the silence may now act on (a gain that rests elsewhere, a ramp with no closed form):
    /// [`rest_runner`](Self::rest_runner) asks its `at_rest` again, and reports once it says so, with no
    /// clear. It does nothing where no report stands.
    ///
    /// A node does not say it for a value its `advance` covers, and stays reported.
    pub const fn end_report(&mut self) {
        if self.latched {
            self.latched = false;
            self.rechecking = true;
        }
    }

    /// While `ramping`, the next [`rest`](Self::rest) or [`rest_runner`](Self::rest_runner) neither clears
    /// nor reports: a ramp is still going that the clear would take to its aim at once, or that
    /// nothing moves on over skipped frames. The silent frames still count, so the report follows
    /// the ramp's end and no tail later. A report that already stands is not asked about: its
    /// runner is moved on over the ramp by its `advance`.
    pub const fn set_ramping(&mut self, ramping: bool) {
        self.ramping = ramping;
    }

    /// The frames of the graph's outputs the node was not called for before this call, which starts
    /// at graph output frame `first` and is `frames` long: before the first call every frame from
    /// frame 0, and after a call that reported idle the frames from the end of that call. It is 0
    /// otherwise (a node that was called on every block was skipped for none).
    ///
    /// A node whose state counts frames (the phase of an oscillator, a position on a grid of its
    /// own) moves it on by this many, so the count is that of the graph wherever the node was first
    /// called. Call it once per block, before [`take_resumed`](Self::take_resumed) and [`rest`](Self::rest):
    /// a first call past frame 0 follows frames the node was not called for, as the call after a
    /// report does, so `take_resumed` answers `true` for it too.
    pub fn start_block(&mut self, first: Frame, frames: Samples) -> Samples {
        let first = first.get();
        let gap = match self.next {
            None => {
                self.reported = first > 0;
                first
            }
            Some(next) if self.latched => first.saturating_sub(next),
            Some(_) => 0,
        };
        self.next = Some(first.saturating_add(frames.get() as u64));
        Samples::new(usize::try_from(gap).unwrap_or(usize::MAX))
    }

    /// Counts a block of `frames` frames that was `quiet` (the signal and every control input
    /// silent) and returns whether the node reports idle. When it does it has called `clear`
    /// first, and the node reports on its `Io`.
    pub fn rest(&mut self, quiet: bool, frames: Samples, clear: impl FnOnce()) -> bool {
        let rung_out = self.ring.count_block(quiet, frames) && !self.ramping;
        self.ramping = false;
        self.latched = rung_out;
        if rung_out {
            clear();
            self.reported = true;
        }
        rung_out
    }

    /// As [`rest`](Self::rest), for a runner that is cleared once and moved on by the frames
    /// skipped, or that says itself when one more frame of silence would change no state
    /// (`is_at_rest` of the dsp's dynamics runners).
    ///
    /// A quiet call reports when the ring-out of the tail has run, after `clear`, or, if it has
    /// not, when `at_rest` returns `true`, with no clear: the runner rests where the silence leaves
    /// it, which a clear would move. A node whose rest is not where its clear puts it sets
    /// [`Tail::Unknown`], so that only the runner's word reports; one that rests at the clear sets
    /// the tail, which reports before a runner that only reaches its rest at the smallest floats.
    ///
    /// The state is cleared once, in the call that first reports. The calls that follow while the
    /// input stays silent report again and clear nothing, and `at_rest` is not asked again, so the
    /// runner a node that is called through the silence runs on is the runner a skipped one is,
    /// the frames [`start_block`](Self::start_block) moved on by its `advance`: a report is never taken
    /// back. A call with sound ends it.
    ///
    /// `runner` is the node's dsp runner: `at_rest` reads it and `clear` clears it, which two
    /// closures over the one runner could not do together.
    pub fn rest_runner<R>(
        &mut self,
        quiet: bool,
        frames: Samples,
        runner: &mut R,
        at_rest: impl FnOnce(&R) -> bool,
        clear: impl FnOnce(&mut R),
    ) -> bool {
        let ramping = core::mem::replace(&mut self.ramping, false);
        if quiet && self.latched {
            self.reported = true;
            return true;
        }
        self.rechecking &= quiet;
        if self.rechecking {
            // The count has already run and a clear has already been made, or was never needed.
            self.latched = !ramping && at_rest(runner);
        } else {
            let rung_out = self.ring.count_block(quiet, frames) && !ramping;
            if rung_out {
                clear(runner);
            }
            self.latched = rung_out || (quiet && !ramping && at_rest(runner));
        }
        self.reported |= self.latched;
        self.latched
    }
}
