//! Which change a processor runs, and since which frame.

use std::sync::{Arc, Weak};

use tutti_graph_node::Running;
use tutti_rt_seqlock::{Attempt, Generation, SeqLockReader, SeqLockWriter};
use tutti_units::Frame;

/// Returns the two ends of the record of what a processor runs: a change's number and the first
/// frame it was used on.
///
/// Give the writer to the processor and keep the reader. Use it where a node takes changes itself,
/// so that your program can ask from which frame one is heard, as
/// [`Setting::running`](crate::Setting::running) does.
///
/// # Examples
///
/// ```
/// use tutti_nodes_control::running_gauge;
/// use tutti_rt_seqlock::Generation;
/// use tutti_units::Frame;
///
/// let (mut writer, reader) = running_gauge();
/// assert_eq!(reader.get().generation, Generation::new(0));
///
/// // In `process`, on every block: only the first frame of a change is kept.
/// writer.set(Generation::new(1), Frame::new(512));
/// writer.set(Generation::new(1), Frame::new(1_024));
/// assert_eq!(reader.get().since, Frame::new(512));
/// ```
#[must_use]
pub fn running_gauge() -> (RunningWriter, RunningReader) {
    let cell = SeqLockWriter::new();
    let alive = Arc::new(());
    let reader = RunningReader {
        cell: cell.reader(),
        alive: Arc::downgrade(&alive),
    };
    let writer = RunningWriter {
        cell,
        last: Generation::new(0),
        _alive: alive,
    };
    (writer, reader)
}

/// The processor's end of [`running_gauge`].
#[derive(Debug)]
pub struct RunningWriter {
    cell: SeqLockWriter<[u64; 2]>,
    last: Generation,
    _alive: Arc<()>,
}

impl RunningWriter {
    /// Says that the change numbered `generation` is used from `frame` on.
    ///
    /// Call it on every block: a number that is not later than the last one changes nothing. It
    /// neither locks nor allocates. See [`running_gauge`] for an example.
    pub fn set(&mut self, generation: Generation, frame: Frame) {
        if generation != self.last && generation.has_reached(self.last) {
            self.last = generation;
            self.cell
                .write([u64::from(generation.get()), frame.get()]);
        }
    }

    /// Returns the number set last.
    #[must_use]
    pub(crate) fn last(&self) -> Generation {
        self.last
    }
}

/// Your program's end of [`running_gauge`].
#[derive(Clone, Debug)]
pub struct RunningReader {
    cell: SeqLockReader<[u64; 2]>,
    alive: Weak<()>,
}

impl RunningReader {
    /// Returns what the processor runs and since which frame. Before it set anything, both are 0.
    ///
    /// See [`running_gauge`] for an example.
    #[must_use]
    pub fn get(&self) -> Running {
        // Written once a change, so a read that a write spoiled is soon made again.
        loop {
            match self.cell.read_once() {
                Attempt::Unwritten => return NOTHING,
                Attempt::Stable(_, [generation, since]) => {
                    return Running {
                        generation: Generation::new(generation as u32),
                        since: Frame::new(since),
                    };
                }
                Attempt::Torn => std::hint::spin_loop(),
            }
        }
    }

    /// Returns whether the writer is alive.
    pub(crate) fn has_writer(&self) -> bool {
        self.alive.strong_count() > 0
    }
}

/// What a processor runs before it is given anything.
pub(crate) const NOTHING: Running = Running {
    generation: Generation::new(0),
    since: Frame::ZERO,
};

/// Returns the later of two records: the higher number, and of one number the earlier frame.
pub(crate) fn later(a: Running, b: Running) -> Running {
    if a.generation == b.generation {
        if b.since < a.since { b } else { a }
    } else if b.generation.has_reached(a.generation) {
        b
    } else {
        a
    }
}
