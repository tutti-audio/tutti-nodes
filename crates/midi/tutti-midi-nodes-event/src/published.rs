//! A setting published by the handle, as a processor reads it.

use arc_lend::Reader;

/// The reader of a setting and the publication it read last.
pub(crate) struct Published<T> {
    reader: Reader<T>,
    seen: u64,
}

impl<T: Send + Sync + 'static> Published<T> {
    pub(crate) fn new(mut reader: Reader<T>) -> Self {
        let seen = reader.lend().seq();
        Self { reader, seen }
    }

    /// Calls `with` with the setting published last.
    pub(crate) fn read<R>(&mut self, with: impl FnOnce(&T) -> R) -> R {
        let loan = self.reader.lend();
        self.seen = loan.seq();
        with(&loan)
    }

    /// Whether a setting was published since the last [`read`](Self::read).
    pub(crate) fn written(&mut self) -> bool {
        self.reader.lend().seq() != self.seen
    }
}
