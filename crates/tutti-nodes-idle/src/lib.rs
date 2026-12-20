#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![no_std]

use tutti_units::{Samples, Tail};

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
