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
use std::sync::{Arc, MutexGuard, Weak};
use std::time::Duration;

use arc_lend::Publisher;
use tutti_graph_node::tutti_rt_notify::Notifier;
use tutti_graph_node::{
    BackgroundWork, Due, PrepareContext, RenderMode, Running, RunningReader, RunningWriter,
    WorkContext, WorkError, running_gauge,
};
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, Seconds};

use crate::PublishedValueReader;
use crate::running::{NOTHING_RUN_YET, later_running};

/// The longest a [`ReplacerWork`] with nothing to do waits to be asked again. What changes what it
/// has to do notifies it.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// The values a playing node can sound, each at a numbered *place*.
///
/// One place is where new notes start. The others keep older values that sounding notes still use.
/// A *voice*, which plays one note, remembers its place and not the value.
///
/// See [`PlaceSource`] for an example.
pub struct PlaceTable<T> {
    table_number: Generation,
    /// The number of the value new notes sound.
    value_number: Generation,
    current: usize,
    places: Box<[Option<Arc<T>>]>,
}

impl<T> PlaceTable<T> {
    /// A table of `places` places with `value` in the first, where new notes sound it.
    fn new(
        table_number: Generation,
        numbered: Generation,
        value: Option<Arc<T>>,
        places: usize,
    ) -> Self {
        let mut table: Box<[Option<Arc<T>>]> =
            core::iter::repeat_with(|| None).take(places).collect();
        if let Some(first) = table.first_mut() {
            *first = value;
        }
        Self {
            table_number,
            value_number: numbered,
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
            .field("number", &self.table_number)
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

/// What the two sides share. No audio thread of a graph that plays in real time takes the lock.
struct ReplacerShared<T> {
    table_publisher: Publisher<PlaceTable<T>>,
    state: Mutex<ReplacerState<T>>,
}

struct ReplacerState<T> {
    /// The number of the last table.
    table_number: Generation,
    /// The number of the value set last.
    newest_value_number: Generation,
    /// The number of the value new notes sound in the last table.
    current_value_number: Generation,
    /// The value set last, while the node cannot yet be given it.
    waiting_value: Option<Arc<T>>,
    /// The values let go and not yet dropped.
    values_to_drop: Vec<Arc<T>>,
    /// What the processor writes, once one has been made.
    processor_reports: Option<ProcessorReports>,
    /// What processors before it ran.
    earlier_running: Running,
    /// Told of what there is to do: the node's, since its last `prepare`.
    notifier: Option<Notifier>,
}

/// The control side's ends of what a processor writes.
struct ProcessorReports {
    /// Upgrades while the processor lives.
    processor_alive: Weak<()>,
    read_table_number: Gauge<Generation>,
    voice_counts: Box<[Gauge<u32>]>,
    running: RunningReader,
}

impl<T> ReplacerState<T> {
    fn live_reports(&self) -> Option<&ProcessorReports> {
        self.processor_reports
            .as_ref()
            .filter(|reports| reports.processor_alive.strong_count() > 0)
    }

    fn running(&self) -> Running {
        let processor = self.processor_reports.as_ref();
        processor.map_or(self.earlier_running, |reports| {
            later_running(self.earlier_running, reports.running.get())
        })
    }

    fn take_next_table_number(&mut self) -> Generation {
        self.table_number = next_generation(self.table_number);
        self.table_number
    }

    /// Notes which values of `before` are in no place of `after`.
    fn collect_dropped_values(&mut self, before: &[Option<Arc<T>>], after: &[Option<Arc<T>>]) {
        for value in before.iter().flatten() {
            let same = |other: &Arc<T>| Arc::ptr_eq(other, value);
            if !after.iter().flatten().any(same) && !self.values_to_drop.iter().any(same) {
                self.values_to_drop.push(Arc::clone(value));
            }
        }
    }
}

/// The number after `number`.
fn next_generation(number: Generation) -> Generation {
    Generation::new(number.get().wrapping_add(1))
}

impl<T> ReplacerShared<T> {
    fn state(&self) -> MutexGuard<'_, ReplacerState<T>> {
        // Every field is whole between two statements, so a panic left nothing half done.
        self.state.lock()
    }
}

impl<T: Send + Sync + 'static> ReplacerShared<T> {
    /// Gives the node the waiting value if it can, and lets go of the values no place needs.
    fn publish_changed_table(&self, state: &mut ReplacerState<T>) {
        let publisher = &self.table_publisher;
        let Some(reports) = state.live_reports() else {
            // No processor reads a table, so no note sounds any value.
            let published = publisher.current();
            let has_extra_places = published.places.len() > 1;
            let waiting = state.waiting_value.take();
            if waiting.is_none() && !has_extra_places {
                return;
            }
            if waiting.is_some() {
                state.current_value_number = state.newest_value_number;
            }
            let value = waiting.or_else(|| published.get(published.current).cloned());
            let number = state.take_next_table_number();
            let table = PlaceTable::new(number, state.current_value_number, value, 1);
            state.collect_dropped_values(&published.places, &table.places);
            publisher.publish(table);
            return;
        };
        // The number first, then the counts: see the module's handshake.
        if reports.read_table_number.get() != state.table_number {
            return;
        }
        let published = publisher.current();
        let mut places: Box<[Option<Arc<T>>]> = published
            .places
            .iter()
            .zip(&reports.voice_counts)
            .enumerate()
            .map(|(place, (value, sounding))| {
                let is_kept = place == published.current || sounding.get() > 0;
                value.clone().filter(|_| is_kept)
            })
            .collect();
        let count_values = |places: &[Option<Arc<T>>]| places.iter().flatten().count();
        if state.waiting_value.is_none() && count_values(&places) == count_values(&published.places)
        {
            return;
        }
        let mut current = published.current;
        // The voices sound at most as many places as there are voices and the current one is one
        // more, so a place is free.
        let free = places
            .iter_mut()
            .enumerate()
            .find(|(_, value)| value.is_none());
        if let Some((place, free)) = free
            && let Some(value) = state.waiting_value.take()
        {
            *free = Some(value);
            current = place;
            state.current_value_number = state.newest_value_number;
        }
        let number = state.take_next_table_number();
        state.collect_dropped_values(&published.places, &places);
        publisher.publish(PlaceTable {
            table_number: number,
            value_number: state.current_value_number,
            current,
            places,
        });
    }

    /// Returns whether [`publish_changed_table`](Self::publish_changed_table) would change
    /// something, or values wait to be dropped.
    fn has_work(&self, state: &ReplacerState<T>) -> bool {
        if !state.values_to_drop.is_empty() {
            return true;
        }
        let published = self.table_publisher.current();
        let Some(reports) = state.live_reports() else {
            return state.waiting_value.is_some() || published.places.len() > 1;
        };
        if reports.read_table_number.get() != state.table_number {
            return false;
        }
        let mut places = published
            .places
            .iter()
            .zip(&reports.voice_counts)
            .enumerate();
        state.waiting_value.is_some()
            || places.any(|(place, (value, sounding))| {
                place != published.current && value.is_some() && sounding.get() == 0
            })
    }
}

/// Lets your program replace the sound of an instrument while its old notes play on.
///
/// Say an instrument plays a set of samples, and you load another. New notes should use the new
/// set, and notes already sounding should finish with the old one. The audio thread must not copy
/// or free either.
///
/// [`new`](Self::new) returns this and a [`Replacer`]. Your program keeps the `Replacer`. The node
/// keeps the source, and uses it twice:
///
/// - in `prepare`, [`reader`](Self::reader) for its processor;
/// - in `take_work`, [`work`](Self::work), which lets new values in and drops old ones.
///
/// Clones of a source share the same values. The crate's `instrument` example is a whole node.
///
/// # Examples
///
/// One voice plays on while the value is replaced:
///
/// ```
/// use std::num::NonZeroUsize;
/// use std::sync::Arc;
/// use arc_lend::Collector;
/// use tutti_graph_node::tutti_rt_notify::Notifiers;
/// use tutti_graph_node::{BackgroundWork, PrepareContext, RenderConfig, WorkContext};
/// use tutti_nodes_control::PlaceSource;
/// use tutti_units::Frame;
///
/// let piano = Arc::new("piano");
/// let (source, replacer) = PlaceSource::new(Arc::clone(&piano));
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// # let (notifiers, _tick) = Notifiers::new();
/// # let (notifier, _listener) = notifiers.notifier();
/// // In `prepare`, for a node of one voice.
/// let mut reader = source.reader(&mut cx, NonZeroUsize::MIN)?;
/// // In `take_work`. A graph serves it; here it is called by hand.
/// let mut work = source.work();
///
/// // First block: a note starts. The voice keeps the place.
/// let note = reader.read(Frame::ZERO, |table| table.current());
/// reader.report_sounding_places([note].into_iter());
///
/// let number = replacer.set(Arc::new("organ"));
///
/// // Next block: the old note keeps its piano, and a new note would sound the organ.
/// reader.read(Frame::new(512), |table| {
///     assert_eq!(table.get(note).map(|value| **value), Some("piano"));
///     assert_eq!(table.get(table.current()).map(|value| **value), Some("organ"));
/// });
/// reader.report_sounding_places([note].into_iter());
/// let running = replacer.running();
/// assert!(running.generation.has_reached(number));
/// assert_eq!(running.since, Frame::new(512));
///
/// // The note has ended: the work drops the piano, off the audio thread.
/// reader.report_sounding_places(std::iter::empty());
/// work.step(&mut WorkContext::new(Frame::new(1_024), &notifier))?;
/// reader.read(Frame::new(1_024), |_| {});
/// collector.tick();
/// assert_eq!(Arc::strong_count(&piano), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct PlaceSource<T>(Arc<ReplacerShared<T>>);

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
        let places = Arc::new(ReplacerShared {
            table_publisher: Publisher::new(PlaceTable::new(number, number, Some(first), 1)),
            state: Mutex::new(ReplacerState {
                table_number: number,
                newest_value_number: number,
                current_value_number: number,
                waiting_value: None,
                values_to_drop: Vec::new(),
                processor_reports: None,
                earlier_running: NOTHING_RUN_YET,
                notifier: None,
            }),
        });
        (Self(Arc::clone(&places)), Replacer(places))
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
        if state.live_reports().is_some() {
            return Err(ReaderInUse);
        }
        // A place for the value of each voice, one for the value new notes sound, which may have
        // none, and one for the value that comes next.
        let place_count = voices.get() + 2;
        let published = shared.table_publisher.current();
        let value = published.get(published.current).cloned();
        shared.table_publisher.publish(PlaceTable::new(
            state.table_number,
            state.current_value_number,
            value,
            place_count,
        ));
        let table_reader = PublishedValueReader::new(&shared.table_publisher, cx);
        let (count_writers, voice_counts): (Vec<_>, Vec<_>) =
            (0..place_count).map(|_| gauge(0_u32)).unzip();
        let (read_table_writer, read_table_number) = gauge(state.table_number);
        let (running_writer, running) = running_gauge();
        let alive = Arc::new(());
        state.earlier_running = state.running();
        state.processor_reports = Some(ProcessorReports {
            processor_alive: Arc::downgrade(&alive),
            read_table_number,
            voice_counts: voice_counts.into(),
            running,
        });
        let notifier = cx.notifier();
        state.notifier = Some(notifier.clone());
        let is_offline = cx.config().mode() == RenderMode::Offline;
        Ok(PlaceReader {
            table_reader,
            read_table_number: state.table_number,
            reported_table_number: state.table_number,
            current_place: 0,
            voices_per_place: vec![0; place_count].into(),
            reported_voices_per_place: vec![0; place_count].into(),
            voice_count_writers: count_writers.into(),
            read_table_writer,
            running: running_writer,
            notifier,
            offline_shared: is_offline.then(|| Arc::clone(shared)),
            _alive: alive,
        })
    }

    /// Returns the work that lets new values in and old ones go, for the node's
    /// [`take_work`](tutti_graph_node::Node::take_work).
    ///
    /// See [`PlaceSource`] for an example.
    #[must_use]
    pub fn work(&self) -> ReplacerWork<T> {
        ReplacerWork(Arc::clone(&self.0))
    }
}

/// A second reader was asked of a [`PlaceSource`] while the first is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a processor that lives reads these places")]
pub struct ReaderInUse;

/// Your program's side of a [`PlaceSource`]: gives a playing node a new value for its new notes.
///
/// The newest value wins. The node takes one change per block, so a value set before it has taken
/// the last one waits, and a newer one replaces it. The node's [`ReplacerWork`] passes it on.
/// Clones replace the same value.
///
/// At most `voices + 2` values are kept for the node, and one waiting. A value given up may stay
/// alive until the next `Graph::reclaim`.
///
/// See [`PlaceSource`] for an example.
pub struct Replacer<T>(Arc<ReplacerShared<T>>);

impl<T> Clone for Replacer<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> fmt::Debug for Replacer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Replacer").finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> Replacer<T> {
    /// Makes `value` what the node's new notes sound, and returns a number to check it with.
    ///
    /// Compare the number with [`running`](Self::running). It allocates and frees, so do not call
    /// it on the audio thread.
    ///
    /// See [`PlaceSource`] for an example.
    pub fn set(&self, value: Arc<T>) -> Generation {
        let shared = &self.0;
        let (number, dropped_values, notifier) = {
            let mut state = shared.state();
            state.newest_value_number = next_generation(state.newest_value_number);
            // A value let go and not yet dropped is kept again.
            state
                .values_to_drop
                .retain(|gone| !Arc::ptr_eq(gone, &value));
            if let Some(replaced) = state.waiting_value.replace(value) {
                let mut still_kept = shared.table_publisher.current().places.to_vec();
                // The one that waits now counts as kept too: it may be the same value.
                still_kept.push(state.waiting_value.clone());
                state.collect_dropped_values(&[Some(replaced)], &still_kept);
            }
            shared.publish_changed_table(&mut state);
            let dropped_values = std::mem::take(&mut state.values_to_drop);
            (
                state.newest_value_number,
                dropped_values,
                state.notifier.clone(),
            )
        };
        // Outside the lock, as freeing may take long.
        drop(dropped_values);
        if let Some(notifier) = notifier {
            notifier.notify();
        }
        number
    }

    /// Returns the number of the last value the node has taken for its new notes, and the first
    /// frame it did.
    ///
    /// Your value is in use once the number [has reached](Generation::has_reached) the one
    /// [`set`](Self::set) returned. One that a newer value replaced counts with the newer one. A
    /// node that was never prepared runs only its first value.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_nodes_control::PlaceSource;
    ///
    /// let (_source, replacer) = PlaceSource::new(Arc::new(1));
    /// let number = replacer.set(Arc::new(2));
    /// // No processor has been made to take it.
    /// assert!(!replacer.running().generation.has_reached(number));
    /// ```
    #[must_use]
    pub fn running(&self) -> Running {
        self.0.state().running()
    }
}

/// The background work of a [`PlaceSource`]: lets a waiting value into the node, and drops the
/// values its notes have finished with.
///
/// A node returns it from [`take_work`](tutti_graph_node::Node::take_work). A node with other work
/// of its own, such as reading a file, keeps one inside and calls it from its own
/// [`due`](BackgroundWork::due) and [`step`](BackgroundWork::step).
///
/// See [`PlaceSource`] for an example.
pub struct ReplacerWork<T>(Arc<ReplacerShared<T>>);

impl<T> fmt::Debug for ReplacerWork<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplacerWork").finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> ReplacerWork<T> {
    /// Returns the values the node may still sound, and the one that waits to be let in.
    ///
    /// Use it in work of your own that keeps something for each value, such as the pages of its
    /// file.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_nodes_control::PlaceSource;
    ///
    /// let (source, replacer) = PlaceSource::new(Arc::new("piano"));
    /// let work = source.work();
    /// replacer.set(Arc::new("organ"));
    /// // No processor sounds the piano, so only the organ is kept.
    /// assert_eq!(work.values_in_use(), [Arc::new("organ")]);
    /// ```
    #[must_use]
    pub fn values_in_use(&self) -> Vec<Arc<T>> {
        let state = self.0.state();
        let published = self.0.table_publisher.current();
        let places = published.places.iter().flatten();
        places.chain(&state.waiting_value).cloned().collect()
    }

    /// Brings `list` up to [`values_in_use`](Self::values_in_use), and returns whether it changed.
    ///
    /// Values no longer kept leave it, and new ones are added at its end, so the newest is last.
    /// A value in both keeps its place. It locks and allocates.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_nodes_control::PlaceSource;
    ///
    /// let (source, replacer) = PlaceSource::new(Arc::new("piano"));
    /// let work = source.work();
    /// let mut list = Vec::new();
    /// assert!(work.update_values_in_use(&mut list));
    /// assert!(!work.update_values_in_use(&mut list));
    ///
    /// replacer.set(Arc::new("organ"));
    /// assert!(work.update_values_in_use(&mut list));
    /// assert_eq!(list, [Arc::new("organ")]);
    /// ```
    pub fn update_values_in_use(&self, list: &mut Vec<Arc<T>>) -> bool {
        let among = |all: &[Arc<T>], one: &Arc<T>| all.iter().any(|other| Arc::ptr_eq(other, one));
        let in_use = self.values_in_use();
        let is_same = in_use.iter().all(|value| among(list, value))
            && list.iter().all(|value| among(&in_use, value));
        if is_same {
            return false;
        }
        list.retain(|value| among(&in_use, value));
        for value in in_use {
            if !among(list, &value) {
                list.push(value);
            }
        }
        true
    }
}

impl<T: Send + Sync + 'static> BackgroundWork for ReplacerWork<T> {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        if self.0.has_work(&self.0.state()) {
            Due::Now {
                time_left: Seconds::ZERO,
            }
        } else {
            Due::After {
                wait: IDLE_CHECK_INTERVAL,
                time_left: None,
            }
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        let dropped_values = {
            let mut state = self.0.state();
            self.0.publish_changed_table(&mut state);
            std::mem::take(&mut state.values_to_drop)
        };
        drop(dropped_values);
        Ok(())
    }
}

/// The processor's side of a [`PlaceSource`].
///
/// Each block: [`read`](Self::read) the table, start and sound notes, then
/// [`report_sounding_places`](Self::report_sounding_places) which places still sound.
pub struct PlaceReader<T> {
    table_reader: PublishedValueReader<PlaceTable<T>>,
    /// The number of the table the block read.
    read_table_number: Generation,
    /// The number of the table reported last.
    reported_table_number: Generation,
    /// The place of the value new notes sound.
    current_place: usize,
    /// The voices at each place, kept while they are counted.
    voices_per_place: Box<[u32]>,
    reported_voices_per_place: Box<[u32]>,
    voice_count_writers: Box<[GaugeWriter<u32>]>,
    read_table_writer: GaugeWriter<Generation>,
    running: RunningWriter,
    /// Told when a value can be let in or dropped.
    notifier: Notifier,
    /// Offline, the processor publishes new tables itself.
    offline_shared: Option<Arc<ReplacerShared<T>>>,
    /// What the [`Replacer`] tells a living processor by.
    _alive: Arc<()>,
}

impl<T> fmt::Debug for PlaceReader<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaceReader")
            .field("read", &self.read_table_number)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> PlaceReader<T> {
    /// Calls `block` with the current table and returns its result.
    ///
    /// Call it once per block, before [`report_sounding_places`](Self::report_sounding_places),
    /// with the block's first frame of the node's output. A value read here counts as running from
    /// `first`: [`Replacer::running`] says so. To look at the table before a block has run, such as
    /// in `prepare`, use [`peek`](Self::peek).
    ///
    /// In a graph that renders [offline](RenderMode::Offline), a value set before the block is in
    /// this table, unless the last table was not yet reported: no work has to run.
    ///
    /// See [`PlaceSource`] for an example.
    pub fn read<R>(&mut self, first: Frame, block: impl FnOnce(&PlaceTable<T>) -> R) -> R {
        if let Some(shared) = &self.offline_shared {
            let dropped_values = {
                let mut state = shared.state();
                shared.publish_changed_table(&mut state);
                std::mem::take(&mut state.values_to_drop)
            };
            drop(dropped_values);
        }
        let Self {
            table_reader,
            read_table_number,
            current_place,
            running,
            ..
        } = self;
        table_reader.read(first, |table| {
            *read_table_number = table.table_number;
            *current_place = table.current;
            running.set(table.value_number, first);
            block(table)
        })
    }

    /// Calls `with` with the current table and returns its result, without taking it.
    ///
    /// For `prepare`, to work out what a processor starts from. No block has run with the value,
    /// so [`Replacer::running`] does not move: a value is running once a block ran on it, not at
    /// `prepare`. [`has_new_value`](Self::has_new_value) answers as before.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use std::sync::Arc;
    /// # use arc_lend::Collector;
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_nodes_control::PlaceSource;
    ///
    /// let (source, replacer) = PlaceSource::new(Arc::new("piano"));
    /// let number = replacer.set(Arc::new("organ"));
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// // In `prepare`.
    /// let mut reader = source.reader(&mut cx, NonZeroUsize::MIN)?;
    /// let current = reader.peek(|table| table.get(table.current()).map(|value| **value));
    /// assert_eq!(current, Some("organ"));
    /// assert!(!replacer.running().generation.has_reached(number));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn peek<R>(&mut self, with: impl FnOnce(&PlaceTable<T>) -> R) -> R {
        self.table_reader.peek(with)
    }

    /// Tells the other side which places still sound, `voices` being the place of each voice.
    ///
    /// Name every sounding voice at the end of every block. A value at a place left out may be
    /// given up.
    ///
    /// See [`PlaceSource`] for an example.
    pub fn report_sounding_places(&mut self, voices: impl Iterator<Item = usize>) {
        self.voices_per_place.fill(0);
        for place in voices {
            if let Some(count) = self.voices_per_place.get_mut(place) {
                *count += 1;
            }
        }
        for (gauge, &count) in self
            .voice_count_writers
            .iter_mut()
            .zip(&self.voices_per_place)
        {
            gauge.set(count);
        }
        self.read_table_writer.set(self.read_table_number);
        let is_place_freed = self
            .voices_per_place
            .iter()
            .zip(&self.reported_voices_per_place)
            .enumerate()
            .any(|(place, (&now, &before))| place != self.current_place && now == 0 && before > 0);
        if is_place_freed || self.read_table_number != self.reported_table_number {
            self.reported_table_number = self.read_table_number;
            self.notifier.notify();
        }
        self.reported_voices_per_place
            .copy_from_slice(&self.voices_per_place);
    }

    /// Returns whether a new table arrived since the last [`read`](Self::read).
    ///
    /// Return this from the processor's `wakes`, so that a sleeping node takes the change.
    pub fn has_new_value(&mut self) -> bool {
        self.table_reader.has_new_value()
    }
}

#[cfg(all(test, loom))]
mod model;
