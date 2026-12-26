//! A value your program sets, and a processor takes.

use core::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_lend::Publisher;
use tutti_graph_node::PrepareContext;
use tutti_rt_seqlock::Generation;

use crate::Published;

/// A value your program can change while a node plays, and ask whether the node has taken it.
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
/// assert!(!table.applied().has_reached(number)); // pending
///
/// // In the processor's `process`.
/// assert_eq!(reader.read(|values| values[0]), 0.25);
/// assert!(table.applied().has_reached(number));
/// ```
pub struct Setting<T> {
    /// The value set last. Its publish number is the value's [`Generation`].
    cell: Publisher<T>,
    /// The highest number any processor has taken. A node prepared again has a second processor
    /// while the first still plays, so both write here and the higher number stays.
    taken: Arc<AtomicU64>,
}

/// The [`Generation`] of the publish numbered `seq`.
fn generation(seq: u64) -> Generation {
    // A generation wraps, and is compared with `has_reached`.
    Generation::new(seq as u32)
}

impl<T: Send + Sync + 'static> Setting<T> {
    /// Creates a setting that starts at `value`.
    ///
    /// The starting value has generation 0 and counts as applied.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::Setting;
    /// use tutti_rt_seqlock::Generation;
    ///
    /// let setting = Setting::new("up");
    /// assert_eq!(setting.get(), "up");
    /// assert_eq!(setting.applied(), Generation::new(0));
    /// ```
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            cell: Publisher::new(value),
            taken: Arc::new(AtomicU64::new(0)),
        }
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
            let seq = self.cell.seq();
            match self.cell.publish_if_seq(seq, value) {
                Ok(new) => return generation(new),
                Err(back) => value = back,
            }
        }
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
        T::clone(&self.cell.current())
    }

    /// Returns the number of the last value a processor has taken.
    ///
    /// Your value is in use once this [has reached](Generation::has_reached) the number
    /// [`set`](Self::set) returned. One that a newer value replaced counts as applied with the
    /// newer one. The number never goes back, also when the graph prepares the node again.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_control::Setting;
    ///
    /// let setting = Setting::new(1);
    /// let number = setting.set(2);
    /// // No processor has been made to take it.
    /// assert!(!setting.applied().has_reached(number));
    /// ```
    #[must_use]
    pub fn applied(&self) -> Generation {
        generation(self.taken.load(Ordering::Acquire))
    }

    /// Returns a processor's side of the setting.
    ///
    /// For a node's `prepare`, since it allocates. What the processor then
    /// [reads](Published::read) counts as applied.
    ///
    /// See [`Setting`] for an example.
    #[must_use]
    pub fn reader(&self, cx: &mut PrepareContext<'_>) -> Published<T> {
        Published::noting(&self.cell, cx, Arc::clone(&self.taken))
    }
}

impl<T> Clone for Setting<T> {
    fn clone(&self) -> Self {
        Self {
            cell: self.cell.clone(),
            taken: Arc::clone(&self.taken),
        }
    }
}

impl<T> fmt::Debug for Setting<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Setting")
            .field("applied", &generation(self.taken.load(Ordering::Acquire)))
            .finish_non_exhaustive()
    }
}
