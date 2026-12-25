//! [`Scheduler`]: events to come, by frame.

use alloc::collections::BinaryHeap;
use core::cmp::Ordering;
use core::fmt;

use tutti_units::{Frame, Losses};

/// An event a full [`Scheduler`] gave back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulerFull<T>(
    /// The event that was not taken.
    pub T,
);

impl<T> fmt::Display for SchedulerFull<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the scheduler is full")
    }
}

impl<T: fmt::Debug> core::error::Error for SchedulerFull<T> {}

/// An event and when it is due. Ordered so that the greatest is the next one.
#[derive(Debug)]
struct Pending<T, K> {
    at: K,
    /// The number of the push, which keeps events of one frame in the order they came.
    order: u64,
    event: T,
}

impl<T, K: Ord + Copy> Ord for Pending<T, K> {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.at, other.order).cmp(&(self.at, self.order))
    }
}

impl<T, K: Ord + Copy> PartialOrd for Pending<T, K> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T, K: Ord + Copy> PartialEq for Pending<T, K> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T, K: Ord + Copy> Eq for Pending<T, K> {}

/// A queue of a fixed capacity of events to come, each at a [`Frame`]: the echoes of a delay, the
/// gates of an arpeggiator.
///
/// `K` is what an event's time is counted in: [`Frame`]s unless said otherwise.
///
/// Events come out by frame, and those of one frame in the order they were pushed. After
/// [`new`](Self::new) nothing allocates; a push or a pop takes a number of steps logarithmic in
/// the number of events kept.
///
/// ```
/// use tutti_midi_effects::{Scheduler, SchedulerFull};
/// use tutti_units::Frame;
///
/// let mut scheduler = Scheduler::new(2);
/// scheduler.push(Frame::new(90), "off")?;
/// scheduler.push(Frame::new(10), "on")?;
/// assert_eq!(scheduler.push(Frame::new(20), "more"), Err(SchedulerFull("more")));
/// // A block of the frames 0 to 63.
/// assert_eq!(scheduler.pop_before(Frame::new(64)), Some((Frame::new(10), "on")));
/// assert_eq!(scheduler.pop_before(Frame::new(64)), None);
/// # Ok::<(), SchedulerFull<&str>>(())
/// ```
#[derive(Debug)]
pub struct Scheduler<T, K = Frame> {
    /// Never longer than `capacity`, so it never grows.
    pending: BinaryHeap<Pending<T, K>>,
    capacity: usize,
    pushes: u64,
    losses: Losses,
}

impl<T, K: Ord + Copy> Scheduler<T, K> {
    /// An empty scheduler of `capacity` events.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            pending: BinaryHeap::with_capacity(capacity),
            capacity,
            pushes: 0,
            losses: Losses::ZERO,
        }
    }

    /// Keeps `event` until the frame `at`.
    ///
    /// # Errors
    ///
    /// [`SchedulerFull`], with the event, when the scheduler keeps its capacity already. The
    /// refusal is counted.
    pub fn push(&mut self, at: K, event: T) -> Result<(), SchedulerFull<T>> {
        if self.pending.len() >= self.capacity {
            self.losses += Losses::refused(1);
            return Err(SchedulerFull(event));
        }
        // A 64-bit count of pushes does not wrap in practice.
        let order = self.pushes;
        self.pushes = self.pushes.wrapping_add(1);
        self.pending.push(Pending { at, order, event });
        Ok(())
    }

    /// Takes the next event due before the frame `end`, the first frame past a block, with the
    /// frame it was due at: one that was due before the block comes out too.
    pub fn pop_before(&mut self, end: K) -> Option<(K, T)> {
        if self.pending.peek()?.at >= end {
            return None;
        }
        self.pending.pop().map(|p| (p.at, p.event))
    }

    /// The frame of the next event, or `None` when there is none.
    #[must_use]
    pub fn next_frame(&self) -> Option<K> {
        self.pending.peek().map(|p| p.at)
    }

    /// The events kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Whether there is no event.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// The most events it keeps.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The events refused so far.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses
    }

    /// Forgets the events `keep` answers `false` for. It takes a number of steps linear in the
    /// events kept, and allocates nothing.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        self.pending.retain(|pending| keep(&pending.event));
    }

    /// Forgets every event.
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}
