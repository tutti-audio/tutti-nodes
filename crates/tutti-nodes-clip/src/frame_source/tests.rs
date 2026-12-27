//! A loom model of the order a processor takes its arrivals and its publications in, over a ring
//! with `rtrb`'s release and acquire in its place: `rtrb` is not built on loom's atomics.

use super::{DrainArrivals, drain_then_borrow};
use loom::sync::Arc;
use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::thread;

/// A ring of one place, holding the publication a swap was planned from.
#[derive(Default)]
struct Ring {
    tail: AtomicUsize,
    place: AtomicUsize,
}

/// The reading end, and the newest publication any swap it drained was planned from.
struct Arrivals {
    ring: Arc<Ring>,
    installed: usize,
}

impl DrainArrivals for Arrivals {
    fn drain(&mut self) {
        if self.ring.tail.load(Ordering::Acquire) == 1 {
            self.installed = self.ring.place.load(Ordering::Relaxed);
        }
    }
}

#[test]
fn what_is_borrowed_is_no_older_than_what_the_drained_swaps_saw() {
    loom::model(|| {
        let published = Arc::new(AtomicUsize::new(0));
        let ring = Arc::new(Ring::default());

        let control = {
            let published = Arc::clone(&published);
            thread::spawn(move || published.store(1, Ordering::Release))
        };
        let feeder = {
            let (published, ring) = (Arc::clone(&published), Arc::clone(&ring));
            thread::spawn(move || {
                let seen = published.load(Ordering::Acquire);
                ring.place.store(seen, Ordering::Relaxed);
                ring.tail.store(1, Ordering::Release);
            })
        };

        let mut arrivals = Arrivals { ring, installed: 0 };
        let borrowed = drain_then_borrow(&mut arrivals, |_| published.load(Ordering::Acquire));
        assert!(
            borrowed >= arrivals.installed,
            "a swap planned from publication {} is installed under publication {borrowed}",
            arrivals.installed
        );

        control.join().unwrap();
        feeder.join().unwrap();
    });
}
