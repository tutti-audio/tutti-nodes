//! Replacing what the notes of a playing node sound.
//!
//! # The handshake
//!
//! The control side publishes a [`PlaceTable`]: places for values, one of them the place a new note
//! sounds, under a number. A voice keeps its value's place, never the value. At the end of each
//! block the processor writes how many voices sound at each place, and then the number of the table
//! the block read.
//!
//! The control side publishes only once it reads back the number it published last, so no table is
//! passed over while the processor may be starting notes by it. It then lets a value go from a
//! place that is not the new note's and that no voice sounds: no later block starts a note there,
//! so a count of zero stays zero. It reads the number before the counts: a note on such a place was
//! started by a block that read an earlier table, so by one before the block that wrote the number,
//! and what that block counted is seen once the number is.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use arc_lend::Publisher;
use tutti_graph_node::PrepareContext;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;

use crate::Published;

/// The values a playing node can sound, each at a numbered *place*.
///
/// One place is where new notes start. The others keep older values that sounding notes still use.
/// A *voice*, which plays one note, remembers its place and not the value.
///
/// See [`PlaceSource`] for an example.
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

    /// Returns the place of the value a new note sounds.
    #[must_use]
    pub fn current(&self) -> usize {
        self.current
    }

    /// Returns the value at `place`, or `None` if the place is empty or does not exist.
    ///
    /// See [`PlaceSource`] for an example.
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

/// Lets your program replace the sound of an instrument while its old notes play on.
///
/// Say an instrument plays a set of samples, and you load another. New notes should use the new
/// set, and notes already sounding should finish with the old one. The audio thread must not copy
/// or free either.
///
/// [`new`](Self::new) returns this and a [`Replacer`]. The node keeps this and asks it for a
/// [`PlaceReader`] in `prepare`. Your program keeps the `Replacer`. Clones share the same values.
///
/// # Examples
///
/// One voice plays on while the value is replaced:
///
/// ```
/// use std::num::NonZeroUsize;
/// use std::sync::Arc;
/// use arc_lend::Collector;
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_nodes_control::PlaceSource;
///
/// let (source, mut replacer) = PlaceSource::new(Arc::new("piano"));
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// // In `prepare`, for a node of one voice.
/// let mut reader = source.reader(&mut cx, NonZeroUsize::MIN)?;
///
/// // First block: a note starts. The voice keeps the place.
/// let note = reader.read(|table| table.current());
/// reader.report([note].into_iter());
///
/// let applied = replacer.set(Arc::new("organ"));
///
/// // Next block: the old note keeps its piano, and a new note would sound the organ.
/// reader.read(|table| {
///     assert_eq!(table.get(note).map(|value| **value), Some("piano"));
///     assert_eq!(table.get(table.current()).map(|value| **value), Some("organ"));
/// });
/// reader.report([note].into_iter());
/// assert!(replacer.applied().has_reached(applied));
///
/// // The note has ended: the piano comes back to your program, to be dropped there.
/// reader.report(std::iter::empty());
/// assert_eq!(replacer.collect(), [Arc::new("piano")]);
/// # Ok::<(), tutti_nodes_control::ReaderInUse>(())
/// ```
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
    /// Returns a source and its [`Replacer`], for a node whose new notes sound `first`.
    ///
    /// See [`PlaceSource`] for an example.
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

    /// Returns the processor's side, for a processor with `voices` voices.
    ///
    /// It allocates, so call it from `prepare`.
    ///
    /// # Errors
    ///
    /// Returns [`ReaderInUse`] while an earlier reader of this source is alive. A [`Replacer`]
    /// works with one processor at a time.
    ///
    /// See [`PlaceSource`] for an example.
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

/// A second reader was asked of a [`PlaceSource`] while the first is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a processor that lives reads these places")]
pub struct ReaderInUse;

/// Your program's side of a [`PlaceSource`]: gives a playing node a new value for its new notes.
///
/// The newest value wins. The node takes one change per block, so a value set before it has taken
/// the last one **waits**. Only [`collect`](Self::collect) or another [`set`](Self::set) passes it
/// on. A newer value replaces one that waits, and the node then never gets the older one.
///
/// At most `voices + 2` values are kept for the node, and one waiting. A value given back may stay
/// alive until the next `Graph::reclaim`.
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
    /// Makes `value` what the node's new notes sound, and returns a number to check it with.
    ///
    /// The change reaches the node now, or, if it has not taken the last one, at a later
    /// [`collect`](Self::collect). Compare the number with [`applied`](Self::applied). A value that
    /// was waiting is dropped from the queue and comes back from `collect`.
    ///
    /// It allocates, so do not call it on the audio thread.
    ///
    /// See [`PlaceSource`] for an example.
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

    /// Returns the number of the last value the node has taken for its new notes.
    ///
    /// Your value is in use once this [has reached](Generation::has_reached) the number
    /// [`set`](Self::set) returned. One that a newer value replaced counts as applied with the
    /// newer one.
    ///
    /// A waiting value is not applied until a [`collect`](Self::collect) passes it on and the node
    /// runs. A node that was never prepared has applied only its first value.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_nodes_control::PlaceSource;
    ///
    /// let (_source, mut replacer) = PlaceSource::new(Arc::new(1));
    /// let number = replacer.set(Arc::new(2));
    /// // No processor has been made to take it.
    /// assert!(!replacer.applied().has_reached(number));
    /// ```
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.shared.state().applied()
    }

    /// Passes on a waiting value if it can, and returns the values the node no longer keeps.
    ///
    /// Call it now and then, for instance once per frame of your user interface. It returns each
    /// value given up since the last call, so that your program drops them. A value set twice and
    /// still kept is not among them.
    ///
    /// It allocates and frees, so do not call it on the audio thread. See [`PlaceSource`] for an
    /// example.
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

/// The processor's side of a [`PlaceSource`].
///
/// Each block: [`read`](Self::read) the table, start and sound notes, then [`report`](Self::report)
/// which places still sound.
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
    /// Calls `block` with the current table and returns its result.
    ///
    /// Call it once per block, before [`report`](Self::report).
    ///
    /// See [`PlaceSource`] for an example.
    pub fn read<R>(&mut self, block: impl FnOnce(&PlaceTable<T>) -> R) -> R {
        let read = &mut self.read;
        self.tables.read(|table| {
            *read = table.number;
            block(table)
        })
    }

    /// Tells the other side which places still sound, `voices` being the place of each voice.
    ///
    /// Name every sounding voice at the end of every block. A value at a place left out may be
    /// given up.
    ///
    /// See [`PlaceSource`] for an example.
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

    /// Returns whether a new table arrived since the last [`read`](Self::read).
    ///
    /// Return this from the processor's `wakes`, so that a sleeping node takes the change.
    pub fn written(&mut self) -> bool {
        self.tables.written()
    }
}

#[cfg(all(test, loom))]
mod model;

#[cfg(all(test, not(loom)))]
mod tests;
