//! [`Published`].

use arc_lend::Reader;

/// The reader of a value published through an [`arc_lend::Publisher`], and the publication it read
/// last: how a processor reads a setting that is no number, or the transport of a synced node, and
/// tells whether it must wake for a new one.
///
/// ```
/// use arc_lend::Publisher;
/// use tutti_nodes_control::Published;
///
/// let publisher = Publisher::new(1_u32);
/// let mut published = Published::new(publisher.reader());
/// publisher.publish(2);
/// assert!(published.written());
/// assert_eq!(published.read(|value| *value), 2);
/// assert!(!published.written());
/// ```
pub struct Published<T> {
    reader: Reader<T>,
    seen: u64,
}

impl<T> core::fmt::Debug for Published<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Published")
            .field("seen", &self.seen)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> Published<T> {
    /// Reads through `reader`, which is built on the control side. The value in force now counts
    /// as read.
    #[must_use]
    pub fn new(mut reader: Reader<T>) -> Self {
        let seen = reader.lend().seq();
        Self { reader, seen }
    }

    /// Calls `with` with the setting published last.
    pub fn read<R>(&mut self, with: impl FnOnce(&T) -> R) -> R {
        let loan = self.reader.lend();
        self.seen = loan.seq();
        with(&loan)
    }

    /// Whether a setting was published since the last [`read`](Self::read).
    pub fn written(&mut self) -> bool {
        self.reader.lend().seq() != self.seen
    }
}
