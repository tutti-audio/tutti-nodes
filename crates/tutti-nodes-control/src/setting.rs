//! A value your program sets, and a processor takes.

use core::convert::Infallible;
use core::fmt;
use std::sync::Arc;

use arc_lend::Publisher;
use tutti_graph_node::{PrepareContext, Running, RunningReader, running_gauge};
use tutti_rt_lock::Mutex;
use tutti_rt_seqlock::Generation;

use crate::PublishedValueReader;
use crate::notifier_list::NotifierList;
use crate::published::generation_of_seq;
use crate::running::{NOTHING_RUN_YET, later_running};

/// A value your program can change while a node plays, and ask from when the node has used it.
///
/// Use it for what is too big for a knob, such as a table or a pattern. For a number, use a
/// [`Param`](tutti_param::Param). A clone is a handle to the same value.
///
/// # Examples
///
/// A value is pending until a processor takes it:
///
/// ```
/// use arc_lend::Collector;
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_nodes_control::Setting;
/// use tutti_units::Frame;
///
/// let table = Setting::new(vec![1.0f32, 0.5]);
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// // In the node's `prepare`.
/// let mut reader = table.reader(&mut cx);
///
/// // In your program.
/// let number = table.set(vec![0.25]);
/// assert_eq!(table.get(), [0.25]);
/// assert!(!table.running().generation.has_reached(number)); // pending
///
/// // In the processor's `process`.
/// assert_eq!(reader.read(Frame::new(512), |values| values[0]), 0.25);
/// let running = table.running();
/// assert!(running.generation.has_reached(number));
/// assert_eq!(running.since, Frame::new(512));
/// ```
pub struct Setting<T, E = Infallible> {
    /// The value set last. Its publish number is the value's [`Generation`].
    publisher: Publisher<T>,
    /// Says whether a new value may replace the present one.
    check: Option<CheckRule<T, E>>,
    /// What each processor runs. A node prepared again has a second processor while the first
    /// still plays.
    running_readers: Arc<Mutex<RunningReaders>>,
    /// The background work of the nodes that read it.
    notifiers: NotifierList,
}

/// The rule of a [`Setting`]: called with the new value and the present one.
type CheckRule<T, E> = Arc<dyn Fn(&T, &T) -> Result<(), E> + Send + Sync>;

struct RunningReaders {
    /// The latest of what processors that are gone ran.
    earlier_running: Running,
    live_readers: Vec<RunningReader>,
}

impl RunningReaders {
    /// Keeps what the processors that are gone ran, and forgets them.
    fn drop_closed_readers(&mut self) {
        let past = &mut self.earlier_running;
        self.live_readers.retain(|reader| {
            let is_alive = !reader.is_closed();
            if !is_alive {
                *past = later_running(*past, reader.get());
            }
            is_alive
        });
    }
}

/// A [`Setting`] did not take a value. The value is given back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SetError<T, E = Infallible> {
    /// The setting's rule refused it.
    #[error("the value was refused")]
    RefusedByCheck {
        /// The value that was not set.
        value: T,
        /// What the rule said.
        #[source]
        reason: E,
    },
    /// Another value was set since the one you named.
    #[error("another value was set meanwhile")]
    ChangedMeanwhile {
        /// The value that was not set.
        value: T,
    },
}

impl<T, E> SetError<T, E> {
    /// Returns the value that was not set.
    pub fn into_value(self) -> T {
        match self {
            Self::RefusedByCheck { value, .. } | Self::ChangedMeanwhile { value } => value,
        }
    }
}

impl<T: Send + Sync + 'static> Setting<T> {
    /// Creates a setting that starts at `value` and takes every value.
    ///
    /// The starting value has generation 0 and counts as running.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::Setting;
    /// use tutti_rt_seqlock::Generation;
    ///
    /// let setting = Setting::new("up");
    /// assert_eq!(setting.get(), "up");
    /// assert_eq!(setting.running().generation, Generation::new(0));
    /// ```
    #[must_use]
    pub fn new(value: T) -> Self {
        Self::with_optional_check(value, None)
    }

    /// Changes the value, and returns a number to check it with.
    ///
    /// A processor takes the newest value at its next block, so a value replaced before that is
    /// never played. Calls from several threads are put in one order, and each gets the next
    /// number. The value with the highest number is the one [`get`](Self::get) returns and the
    /// processor plays.
    ///
    /// It allocates and frees, so do not call it on the audio thread.
    ///
    /// # Examples
    ///
    /// Each call has a later number:
    ///
    /// ```
    /// use tutti_nodes_control::Setting;
    ///
    /// let setting = Setting::new(1);
    /// let first = setting.set(2);
    /// let second = setting.set(3);
    /// assert!(second.has_reached(first) && second != first);
    /// assert_eq!(setting.get(), 3);
    /// ```
    pub fn set(&self, value: T) -> Generation {
        let mut value = Arc::new(value);
        loop {
            // `publish` does not say what number it gave, so ask for the one that follows.
            let seq = self.publisher.seq();
            match self.publisher.publish_if_seq(seq, value) {
                Ok(new) => {
                    self.notifiers.notify();
                    return generation_of_seq(new);
                }
                Err(unpublished) => value = unpublished,
            }
        }
    }
}

impl<T: Send + Sync + 'static, E> Setting<T, E> {
    fn with_optional_check(value: T, check: Option<CheckRule<T, E>>) -> Self {
        Self {
            publisher: Publisher::new(value),
            check,
            running_readers: Arc::new(Mutex::new(RunningReaders {
                earlier_running: NOTHING_RUN_YET,
                live_readers: Vec::new(),
            })),
            notifiers: NotifierList::default(),
        }
    }

    /// Creates a setting that starts at `value` and takes only what `check` accepts.
    ///
    /// `check` is called with the new value and the present one. Use it where some changes cannot
    /// be made while the node plays, such as another size of table. It must not set the setting
    /// it checks for: the value set meanwhile would have it called again, without end.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::{SetError, Setting};
    ///
    /// let table = Setting::with_check(vec![0.0f32; 4], |new, old| {
    ///     if new.len() == old.len() { Ok(()) } else { Err("another length") }
    /// });
    /// assert!(table.try_set(vec![1.0; 4]).is_ok());
    ///
    /// let refused = table.try_set(vec![1.0; 8]).unwrap_err();
    /// assert!(matches!(refused, SetError::RefusedByCheck { reason: "another length", .. }));
    /// assert_eq!(refused.into_value().len(), 8);
    /// ```
    #[must_use]
    pub fn with_check(
        value: T,
        check: impl Fn(&T, &T) -> Result<(), E> + Send + Sync + 'static,
    ) -> Self {
        Self::with_optional_check(value, Some(Arc::new(check)))
    }

    /// Changes the value if the setting's rule accepts it, as [`set`](Setting::set) does.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::RefusedByCheck`] with the value if the rule refuses it.
    ///
    /// See [`with_check`](Self::with_check) for an example.
    pub fn try_set(&self, value: T) -> Result<Generation, SetError<T, E>> {
        self.publish_checked(None, value)
    }

    /// Changes the value only if the one set last still has the number `seen`.
    ///
    /// Use it to write what a file restores while your program also writes: note
    /// [`generation`](Self::generation), load the file, and set what is in it. A value your
    /// program wrote meanwhile wins.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::ChangedMeanwhile`] if another value was set since, and
    /// [`SetError::RefusedByCheck`] if the rule refuses the value. Both give the value back.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::{SetError, Setting};
    ///
    /// let setting = Setting::new(1);
    /// let seen = setting.generation();
    /// setting.set(2); // the app writes while the file loads
    /// assert_eq!(setting.set_if_unchanged(seen, 3), Err(SetError::ChangedMeanwhile { value: 3 }));
    /// assert_eq!(setting.get(), 2);
    /// ```
    pub fn set_if_unchanged(
        &self,
        seen: Generation,
        value: T,
    ) -> Result<Generation, SetError<T, E>> {
        self.publish_checked(Some(seen), value)
    }

    fn publish_checked(
        &self,
        seen: Option<Generation>,
        value: T,
    ) -> Result<Generation, SetError<T, E>> {
        let mut value = Arc::new(value);
        loop {
            let seq = self.publisher.seq();
            let is_set_meanwhile = seen.is_some_and(|seen| seen != generation_of_seq(seq));
            let refusal = match &self.check {
                Some(check) if !is_set_meanwhile => check(&value, &self.publisher.current()).err(),
                _ => None,
            };
            if is_set_meanwhile || refusal.is_some() {
                // Nothing else has this `Arc`, as it was not published.
                let value = Arc::into_inner(value).expect("a value that was not published");
                return Err(match refusal {
                    Some(reason) => SetError::RefusedByCheck { value, reason },
                    None => SetError::ChangedMeanwhile { value },
                });
            }
            // It fails if another value came in since the check, which is then made again.
            match self.publisher.publish_if_seq(seq, value) {
                Ok(new) => {
                    self.notifiers.notify();
                    return Ok(generation_of_seq(new));
                }
                Err(unpublished) => value = unpublished,
            }
        }
    }

    /// Returns the number of the value set last, whether or not a processor has taken it.
    ///
    /// See [`set_if_unchanged`](Self::set_if_unchanged) for an example.
    #[must_use]
    pub fn generation(&self) -> Generation {
        generation_of_seq(self.publisher.seq())
    }

    /// Returns the value set last, whether or not a processor has taken it.
    ///
    /// It never waits for the audio thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::Setting;
    ///
    /// let setting = Setting::new(vec![1, 2]);
    /// setting.set(vec![3]); // no processor exists, so this is pending
    /// assert_eq!(setting.get(), [3]);
    /// ```
    #[must_use]
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        T::clone(&self.publisher.current())
    }

    /// Returns the number of the newest value any processor has taken, and the first frame one
    /// used it on.
    ///
    /// Your value is in use by at least one processor once the number
    /// [has reached](Generation::has_reached) the one [`set`](Setting::set) returned, and heard
    /// there once the frame is. Where several nodes read one setting, the others may still be on
    /// an older value. A value that a newer one replaced counts as running with the newer one.
    /// The number never goes back, also when the graph prepares the node again.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::Setting;
    ///
    /// let setting = Setting::new(1);
    /// let number = setting.set(2);
    /// // No processor has been made to take it.
    /// assert!(!setting.running().generation.has_reached(number));
    /// ```
    #[must_use]
    pub fn running(&self) -> Running {
        let mut readers = self.running_readers.lock();
        readers.drop_closed_readers();
        let live = readers.live_readers.iter().map(RunningReader::get);
        live.fold(readers.earlier_running, later_running)
    }

    /// Returns a processor's side of the setting.
    ///
    /// For a node's `prepare`, since it allocates. What the processor then
    /// [reads](PublishedValueReader::read) counts as running.
    ///
    /// The node's background work is notified of every change from now on, by whichever clone
    /// and method it was made. Work that looks at the value takes a reader too and only
    /// [peeks](PublishedValueReader::peek_with_generation), so that
    /// [`running`](Self::running) says what the processor uses.
    ///
    /// See [`Setting`] for an example.
    #[must_use]
    pub fn reader(&self, cx: &mut PrepareContext<'_>) -> PublishedValueReader<T> {
        let (writer, reader) = running_gauge();
        let mut readers = self.running_readers.lock();
        readers.drop_closed_readers();
        readers.live_readers.push(reader);
        self.notifiers.add(cx.notifier());
        PublishedValueReader::with_running_record(&self.publisher, cx, writer)
    }
}

impl<T, E> Clone for Setting<T, E> {
    fn clone(&self) -> Self {
        Self {
            publisher: self.publisher.clone(),
            check: self.check.clone(),
            running_readers: Arc::clone(&self.running_readers),
            notifiers: self.notifiers.clone(),
        }
    }
}

impl<T, E> fmt::Debug for Setting<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Setting").finish_non_exhaustive()
    }
}
