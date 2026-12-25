//! A value a node keeps and lends to one processor at a time.

use core::fmt;
use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot};

/// The refusal of a [`Handoff::lend`] while the processor of an earlier one is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a node has one processor at a time, and one is still alive")]
pub struct ProcessorAlive;

/// A value, `T`, that a node keeps while no processor has it, lends to the processor of a
/// `prepare`, and has back once that processor drops, so a node prepared again (a new config, a
/// node added again) goes on with the same value: the writing end of a ring the app drains, or
/// pages a control side fills.
///
/// The value moves through a `tutti-rt-slot` pair. The processor takes it on the audio thread
/// with [`SlotReceiver::receive`], and its drop sends it back without allocating or freeing.
///
/// # Examples
///
/// ```
/// use tutti_nodes_control::Handoff;
///
/// let mut handoff = Handoff::new(vec![1, 2, 3]);
/// let mut processor = handoff.lend(|_| {})?;
/// assert!(handoff.lend(|_| {}).is_err());
/// assert_eq!(processor.receive(|_| {}, |_, _| {}).map(|v| v.len()), Some(3));
/// drop(processor);
/// let _again = handoff.lend(|values| values.clear())?;
/// # Ok::<(), tutti_nodes_control::ProcessorAlive>(())
/// ```
pub struct Handoff<T: Send> {
    /// The value, while no processor has it.
    at_rest: Option<T>,
    /// The sender of the slot the current processor receives from.
    lent: Option<SlotSender<T>>,
}

impl<T: Send> fmt::Debug for Handoff<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handoff").finish_non_exhaustive()
    }
}

impl<T: Send> Handoff<T> {
    /// Keeps `value` for the first processor.
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            at_rest: Some(value),
            lent: None,
        }
    }

    /// The receiver the processor of this `prepare` takes the value from. `begin` readies the
    /// value for the new processor, and is not called when the lending is refused.
    ///
    /// # Errors
    ///
    /// [`ProcessorAlive`] while the receiver of an earlier lending is alive.
    pub fn lend(&mut self, begin: impl FnOnce(&mut T)) -> Result<SlotReceiver<T>, ProcessorAlive> {
        if self.at_rest.is_none() {
            self.at_rest = self
                .lent
                .as_mut()
                .and_then(SlotSender::take_back)
                .map(Returned::into_inner);
        }
        let mut value = self.at_rest.take().ok_or(ProcessorAlive)?;
        begin(&mut value);
        let (mut sender, receiver) = slot();
        // A new slot is empty, so it refuses nothing; were it to, the value is kept.
        if let Err(value) = sender.send(value) {
            self.at_rest = Some(value);
            return Err(ProcessorAlive);
        }
        self.lent = Some(sender);
        Ok(receiver)
    }
}
