//! [`PlaceSource`], [`Replacer`], [`PlaceReader`] and [`PlaceTable`]: a value the voices of a
//! node sound, replaced while it plays.
//!
//! # The handshake
//!
//! The control side publishes a [`PlaceTable`]: places for values, one of them the place a new
//! note sounds, under a number. A voice keeps its value's place, never the value. At the end of
//! each block the processor writes how many voices sound at each place, and then the number of
//! the table the block read.
//!
//! The control side publishes only once it reads back the number it published last, so no table
//! is passed over while the processor may be starting notes by it. It then lets a value go from a
//! place that is not the new note's and that no voice sounds: no later block starts a note
//! there, so a count of zero stays zero. It reads the number before the counts: a note on such a
//! place was started by a block that read an earlier table, so by one before the block that wrote
//! the number, and what that block counted is seen once the number is.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use arc_lend::Publisher;
use tutti_graph_node::PrepareContext;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;

use crate::Published;

/// The values a block reads: the one a new note sounds, and those whose notes still do, each at
/// a place a voice keeps.
pub struct PlaceTable<T> {
    number: Generation,
    current: usize,
    places: Box<[Option<Arc<T>>]>,
}

impl<T> PlaceTable<T> {
    /// A table of `places` places with `value` in the first, where new notes sound it.
    fn of(number: Generation, value: Option<Arc<T>>, places: usize) -> Self {
        let mut table: Box<[Option<Arc<T>>]> =
            core::iter::repeat_with(|| None).take(places).collect();
        if let Some(first) = table.first_mut() {
            *first = value;
        }
        Self {
            number,
            current: 0,
            places: table,
        }
    }

    /// The place of the value a new note sounds.
    #[must_use]
    pub fn current(&self) -> usize {
        self.current
    }

    /// The value at `place`.
    #[must_use]
    pub fn get(&self, place: usize) -> Option<&Arc<T>> {
        self.places.get(place)?.as_ref()
    }
}

impl<T> fmt::Debug for PlaceTable<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaceTable")
            .field("number", &self.number)
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

/// What the two sides share. No audio thread takes the lock.
struct Shared<T> {
    tables: Publisher<PlaceTable<T>>,
    state: Mutex<State>,
}

struct State {
    /// The number of the last table that had a new one.
    issued: Generation,
    /// The last value put in a table for new notes: the table's number, and the value's.
    installed: (Generation, Generation),
    /// The number of the last value a processor took before that one.
    applied: Generation,
    /// What the processor writes, once one has been made.
    processor: Option<Reports>,
}

/// The control side's ends of what a processor writes.
struct Reports {
    /// Upgrades while the processor lives.
    alive: Weak<()>,
    taken: Gauge<Generation>,
    sounding: Box<[Gauge<u32>]>,
}

impl State {
    fn live(&self) -> Option<&Reports> {
        self.processor
            .as_ref()
            .filter(|reports| reports.alive.strong_count() > 0)
    }

    fn next(&mut self) -> Generation {
        self.issued = next(self.issued);
        self.issued
    }

    /// The number of the last value a processor took.
    fn applied(&self) -> Generation {
        let (table, value) = self.installed;
        match &self.processor {
            Some(reports) if reports.taken.get().has_reached(table) => value,
            _ => self.applied,
        }
    }

    /// Notes that the table `issued` last has the value numbered `value` for new notes.
    fn install(&mut self, value: Generation) {
        self.applied = self.applied();
        self.installed = (self.issued, value);
    }
}

/// The number after `number`.
fn next(number: Generation) -> Generation {
    Generation::new(number.get().wrapping_add(1))
}

impl<T> Shared<T> {
    fn state(&self) -> MutexGuard<'_, State> {
        // Every field is whole between two statements, so a panic left nothing half done.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a node's processors are made from. A clone is of the same values.
pub struct PlaceSource<T>(Arc<Shared<T>>);

impl<T> Clone for PlaceSource<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> fmt::Debug for PlaceSource<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaceSource").finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> PlaceSource<T> {
    /// The source and the [`Replacer`] of a node whose new notes sound `first`.
    #[must_use]
    pub fn new(first: Arc<T>) -> (Self, Replacer<T>) {
        let number = Generation::new(0);
        let shared = Arc::new(Shared {
            tables: Publisher::new(PlaceTable::of(number, Some(first), 1)),
            state: Mutex::new(State {
                issued: number,
                installed: (number, number),
                applied: number,
                processor: None,
            }),
        });
        let replacer = Replacer {
            shared: Arc::clone(&shared),
            issued: number,
            waiting: None,
            gone: Vec::new(),
        };
        (Self(shared), replacer)
    }

    /// The processor's side, for a processor of `voices` voices. It allocates, so it is called
    /// from `prepare`.
    ///
    /// # Errors
    ///
    /// A reader of this source lives: the [`Replacer`] hears one processor.
    pub fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        voices: NonZeroUsize,
    ) -> Result<PlaceReader<T>, ReaderInUse> {
        let shared = &self.0;
        let mut state = shared.state();
        if state.live().is_some() {
            return Err(ReaderInUse);
        }
        // A place for the value of each voice, one for the value new notes sound, which may have
        // none, and one for the value that comes next.
        let places = voices.get() + 2;
        let published = shared.tables.current();
        let value = published.get(published.current).cloned();
        shared
            .tables
            .publish(PlaceTable::of(state.issued, value, places));
        let tables = Published::new(&shared.tables, cx);
        let (writers, sounding): (Vec<_>, Vec<_>) = (0..places).map(|_| gauge(0_u32)).unzip();
        let (taken_writer, taken) = gauge(state.issued);
        let alive = Arc::new(());
        state.processor = Some(Reports {
            alive: Arc::downgrade(&alive),
            taken,
            sounding: sounding.into(),
        });
        Ok(PlaceReader {
            tables,
            read: state.issued,
            counts: vec![0; places].into(),
            sounding: writers.into(),
            taken: taken_writer,
            _alive: alive,
        })
    }
}

/// A second reader was asked of a [`PlaceSource`] whose first one lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a processor that lives reads these places")]
pub struct ReaderInUse;

/// The control side: gives a playing node another value for its new notes, while the sounding
/// ones keep theirs.
///
/// The newest value wins. The node takes one table at a time, so a value set before it has run since
/// the last [`set`](Self::set) **waits**, and only [`collect`](Self::collect) or another `set`
/// installs it; a newer one takes the place of one that waits, which the node then never gets.
/// Either also lets go of the values no note sounds any more, which `collect` hands
/// back. At most voices + 2 values are kept for the node, and one waiting. A value let go may
/// stay alive until the next `Graph::reclaim`.
pub struct Replacer<T> {
    shared: Arc<Shared<T>>,
    /// The number of the value set last.
    issued: Generation,
    /// The value set last, while the node cannot yet be given it.
    waiting: Option<Arc<T>>,
    /// The values let go and not yet handed back.
    gone: Vec<Arc<T>>,
}

impl<T> fmt::Debug for Replacer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Replacer")
            .field("issued", &self.issued)
            .field("waiting", &self.waiting.is_some())
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> Replacer<T> {
    /// Has the node's new notes sound `value`, now or, where the node has not taken the last
    /// table, at a later [`collect`](Self::collect), and answers the number to compare
    /// [`applied`](Self::applied) with. A value that waits is let go for it. It allocates; call it
    /// off the audio thread.
    pub fn set(&mut self, value: Arc<T>) -> Generation {
        self.issued = next(self.issued);
        // A value let go and not yet handed back is kept again.
        self.gone.retain(|gone| !Arc::ptr_eq(gone, &value));
        if let Some(replaced) = self.waiting.replace(value) {
            let shared = Arc::clone(&self.shared);
            let before = [Some(replaced)];
            // The one that waits now counts as kept too: it may be the same value.
            let mut after = shared.tables.current().places.to_vec();
            after.push(self.waiting.clone());
            self.let_go(&before, &after);
        }
        self.install();
        self.issued
    }

    /// The number of the last value the node's new notes sound: a value is applied once this
    /// [has reached](Generation::has_reached) the number its [`set`](Self::set) answered. One that a
    /// newer set replaced counts as applied with the newer one. A value that waits is not applied
    /// before a [`collect`](Self::collect) installs it and the node runs. A node that was never
    /// prepared has applied none but its first.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.shared.state().applied()
    }

    /// Installs the waiting value, if the node has taken the last table, and lets go of the
    /// values no note sounds. Hands back each value let go since the last call, those
    /// [`set`](Self::set) let go among them: one is no longer kept for the node, though
    /// it may stay alive until the next `Graph::reclaim`. A value set twice and still
    /// kept in one place is not among them. It allocates and frees; call it off the audio
    /// thread.
    pub fn collect(&mut self) -> Vec<Arc<T>> {
        self.install();
        core::mem::take(&mut self.gone)
    }

    /// Notes which values of `before` are in no place of `after`.
    fn let_go(&mut self, before: &[Option<Arc<T>>], after: &[Option<Arc<T>>]) {
        for value in before.iter().flatten() {
            let same = |other: &Arc<T>| Arc::ptr_eq(other, value);
            if !after.iter().flatten().any(same) && !self.gone.iter().any(same) {
                self.gone.push(Arc::clone(value));
            }
        }
    }

    fn install(&mut self) {
        let shared = Arc::clone(&self.shared);
        let mut state = shared.state();
        let tables = &shared.tables;
        let Some(reports) = state.live() else {
            // No processor reads a table, so no note sounds any value.
            let published = tables.current();
            let stale = published.places.len() > 1;
            let waiting = self.waiting.take();
            if waiting.is_none() && !stale {
                return;
            }
            let new = waiting.is_some();
            let value = waiting.or_else(|| published.get(published.current).cloned());
            let number = state.next();
            if new {
                state.install(self.issued);
            }
            let table = PlaceTable::of(number, value, 1);
            self.let_go(&published.places, &table.places);
            tables.publish(table);
            return;
        };
        // The number first, then the counts: see the module's handshake.
        if reports.taken.get() != state.issued {
            return;
        }
        let published = tables.current();
        let mut places: Box<[Option<Arc<T>>]> = published
            .places
            .iter()
            .zip(&reports.sounding)
            .enumerate()
            .map(|(place, (value, sounding))| {
                let kept = place == published.current || sounding.get() > 0;
                value.clone().filter(|_| kept)
            })
            .collect();
        let kept = |places: &[Option<Arc<T>>]| places.iter().flatten().count();
        if self.waiting.is_none() && kept(&places) == kept(&published.places) {
            return;
        }
        let mut current = published.current;
        let mut new = false;
        // The voices sound at most as many places as there are voices and the current one is one
        // more, so a place is free.
        let free = places
            .iter_mut()
            .enumerate()
            .find(|(_, value)| value.is_none());
        if let Some((place, free)) = free
            && let Some(value) = self.waiting.take()
        {
            *free = Some(value);
            current = place;
            new = true;
        }
        let number = state.next();
        if new {
            state.install(self.issued);
        }
        self.let_go(&published.places, &places);
        tables.publish(PlaceTable {
            number,
            current,
            places,
        });
    }
}

/// The processor's side: it reads the table in force once a block and reports which of its
/// places the voices sound.
pub struct PlaceReader<T> {
    tables: Published<PlaceTable<T>>,
    /// The number of the table the block read.
    read: Generation,
    /// The voices at each place, kept while they are counted.
    counts: Box<[u32]>,
    sounding: Box<[GaugeWriter<u32>]>,
    taken: GaugeWriter<Generation>,
    /// What the [`Replacer`] tells a living processor by.
    _alive: Arc<()>,
}

impl<T> fmt::Debug for PlaceReader<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaceReader")
            .field("read", &self.read)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> PlaceReader<T> {
    /// Calls `block` with the table in force. A block reads once, before
    /// [`report`](Self::report).
    pub fn read<R>(&mut self, block: impl FnOnce(&PlaceTable<T>) -> R) -> R {
        let read = &mut self.read;
        self.tables.read(|table| {
            *read = table.number;
            block(table)
        })
    }

    /// Writes how many voices sound at each place, `voices` being the place of each, and then the
    /// number of the table read. Every voice that sounds is told, at the end of every block: a
    /// place left out is let go.
    pub fn report(&mut self, voices: impl Iterator<Item = usize>) {
        self.counts.fill(0);
        for place in voices {
            if let Some(count) = self.counts.get_mut(place) {
                *count += 1;
            }
        }
        for (gauge, &count) in self.sounding.iter_mut().zip(&self.counts) {
            gauge.set(count);
        }
        self.taken.set(self.read);
    }

    /// Whether a table was published since the last [`read`](Self::read): what the processor's
    /// `wakes` answers.
    pub fn written(&mut self) -> bool {
        self.tables.written()
    }
}

#[cfg(all(test, loom))]
mod model;

#[cfg(all(test, not(loom)))]
mod tests;
