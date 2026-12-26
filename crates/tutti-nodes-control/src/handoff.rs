//! A value a node keeps and lends to one processor at a time.

use core::fmt;
use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot};

/// A value was asked for while an earlier processor still has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a node has one processor at a time, and one is still alive")]
pub struct ProcessorAlive;

/// Keeps a value that a node's processor uses, and gets it back when the processor is dropped.
///
/// A node is prepared again when the graph restarts with new settings, or when it is added again.
/// Each time it makes a new processor. Use this for what must carry over, such as the sending end
/// of a queue that your program reads.
///
/// The processor receives the value on the audio thread with [`SlotReceiver::receive`]. Dropping
/// the processor sends it back without allocating or freeing memory.
///
/// # Examples
///
/// Two lives of a processor:
///
/// ```
/// use tutti_nodes_control::Handoff;
///
/// let mut handoff = Handoff::new(vec![1, 2, 3]);
///
/// let mut first = handoff.lend(|_| {})?;
/// assert_eq!(first.receive(|_| {}, |_, _| {}).map(|values| values.len()), Some(3));
/// // One processor at a time.
/// assert!(handoff.lend(|_| {}).is_err());
///
/// drop(first);
/// // The value is back. This time it is emptied first.
/// let mut second = handoff.lend(|values| values.clear())?;
/// assert_eq!(second.receive(|_| {}, |_, _| {}).map(|values| values.len()), Some(0));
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
    ///
    /// See [`Handoff`] for an example.
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            at_rest: Some(value),
            lent: None,
        }
    }

    /// Returns the receiver a new processor gets the value from.
    ///
    /// `begin` is first called on the value, to get it ready. Call this from `prepare`.
    ///
    /// # Errors
    ///
    /// Returns [`ProcessorAlive`] while the receiver of an earlier call is alive. `begin` is not
    /// called then.
    ///
    /// See [`Handoff`] for an example.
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
