//! [`FollowsCell`], whether an instrument on the node still takes a controller's value from the
//! cell it shares with the instruments after it.
//!
//! A controller of an instrument's own has one cell for the life of the node. Where a new
//! instrument starts it elsewhere and the app has not moved it, the control side changes the cell
//! while the instrument before still sounds notes, which must not hear that. So the control side
//! first says that the instrument before follows the cell no longer, and then changes it; the
//! processor first reads the cell, and then whether to follow it. The change is a release and the
//! read an acquire, so a processor that reads the new value also reads that it is not to take it.

#[cfg(all(test, loom))]
use loom::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(all(test, loom)))]
use core::sync::atomic::{AtomicBool, Ordering};

use atomic_float::AtomicF64;

/// The order of the processor's read of a cell. The app's writes through a
/// [`Param`](tutti_param::Param) are releases, and so is [`move_start`]'s.
const CELL_READ: Ordering = Ordering::Acquire;

/// The order of [`move_start`]'s write of a cell.
const CELL_WRITE: Ordering = Ordering::Release;

/// A controller's cell, as the two sides here use it: an `f64` in an atomic.
pub(crate) trait SharedCell {
    /// Returns the value, read with [`CELL_READ`].
    fn read(&self) -> f64;

    /// Writes `to` with [`CELL_WRITE`] where the cell is at `from`, and returns whether it was.
    fn replace(&self, from: f64, to: f64) -> bool;
}

impl SharedCell for AtomicF64 {
    fn read(&self) -> f64 {
        self.load(CELL_READ)
    }

    fn replace(&self, from: f64, to: f64) -> bool {
        self.compare_exchange(from, to, CELL_WRITE, Ordering::Relaxed)
            .is_ok()
    }
}

/// Whether one instrument on the node still follows one controller's cell. It does until
/// [`move_start`] says otherwise.
#[derive(Debug)]
pub(crate) struct FollowsCell(AtomicBool);

impl FollowsCell {
    pub(crate) fn new() -> Self {
        Self(AtomicBool::new(true))
    }

    /// Returns the value of `cell` where the instrument is to take it. The processor's side.
    pub(crate) fn read_followed(&self, cell: &impl SharedCell) -> Option<f64> {
        // The cell first: see the module's docs.
        let value = cell.read();
        self.0.load(Ordering::Relaxed).then_some(value)
    }
}

/// Moves `cell` from `from`, where the instrument before left it, to `to`, where the new one
/// starts it, once none of `before` follows it. The control side.
///
/// Where the cell is not at `from`, the app has moved it: it keeps its value, and `before` follow
/// it as they did.
pub(crate) fn move_start<'a>(
    cell: &impl SharedCell,
    from: f64,
    to: f64,
    before: impl Iterator<Item = &'a FollowsCell>,
) {
    let stopped: Vec<&FollowsCell> = before
        .filter(|follows| follows.0.swap(false, Ordering::Relaxed))
        .collect();
    if !cell.replace(from, to) {
        for follows in stopped {
            follows.0.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(all(test, loom))]
mod model {
    use loom::sync::Arc;
    use loom::sync::atomic::AtomicU64;
    use loom::thread;

    use super::*;

    /// Loom's atomic, holding the bits of an `f64`, with the orders of the shipped cell.
    struct Modelled(AtomicU64);

    impl SharedCell for Modelled {
        fn read(&self) -> f64 {
            f64::from_bits(self.0.load(CELL_READ))
        }

        fn replace(&self, from: f64, to: f64) -> bool {
            self.0
                .compare_exchange(from.to_bits(), to.to_bits(), CELL_WRITE, Ordering::Relaxed)
                .is_ok()
        }
    }

    /// The instrument before never takes the value the new one starts the controller at.
    #[test]
    fn a_processor_that_reads_the_new_start_does_not_take_it() {
        loom::model(|| {
            let shared = Arc::new((
                Modelled(AtomicU64::new(0.25_f64.to_bits())),
                FollowsCell::new(),
            ));
            let processor = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || shared.1.read_followed(&shared.0))
            };
            move_start(&shared.0, 0.25, 1.0, core::iter::once(&shared.1));
            let taken = processor.join().expect("the processor");
            assert!(taken != Some(1.0), "took the new instrument's start");
        });
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn a_moved_cell_keeps_its_value_and_is_followed() {
        let (cell, follows) = (AtomicF64::new(0.5), FollowsCell::new());
        move_start(&cell, 0.25, 1.0, core::iter::once(&follows));
        assert_eq!(follows.read_followed(&cell), Some(0.5));
    }

    #[test]
    fn an_unmoved_cell_takes_the_new_start_and_is_followed_no_more() {
        let (cell, follows) = (AtomicF64::new(0.25), FollowsCell::new());
        move_start(&cell, 0.25, 1.0, core::iter::once(&follows));
        assert_eq!(cell.load(Ordering::Relaxed), 1.0);
        assert_eq!(follows.read_followed(&cell), None);
    }
}
