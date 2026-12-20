//! The writing end of a tap, handed to each processor in turn.

use tutti_graph_node::PrepareError;
use tutti_rt_slot::{SlotReceiver, SlotSender, slot};

/// The writing end of a tap's rings, `W`, that the node keeps while no processor has it and takes
/// back when the processor drops, so a node prepared again (a new config, a node added again)
/// writes the same rings.
pub(crate) struct Handoff<W: Send> {
    /// The writing end, while no processor has it.
    at_rest: Option<W>,
    /// The sender of the slot the current processor receives from.
    lent: Option<SlotSender<W>>,
}

impl<W: Send> Handoff<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self {
            at_rest: Some(writer),
            lent: None,
        }
    }

    /// Whether a processor has the writing end now.
    pub(crate) fn is_lent(&self) -> bool {
        self.at_rest.is_none()
    }

    /// The receiver the processor of this prepare reads the writing end from. It is returned to
    /// the node when the processor drops, on the control side: the slot only moves the value.
    /// `begin` readies the writing end for the new processor.
    ///
    /// # Errors
    ///
    /// [`PrepareError`] while the processor of an earlier prepare is alive.
    pub(crate) fn lend(
        &mut self,
        begin: impl FnOnce(&mut W),
    ) -> Result<SlotReceiver<W>, PrepareError> {
        if self.at_rest.is_none() {
            self.at_rest = self
                .lent
                .as_mut()
                .and_then(SlotSender::take_back)
                .map(tutti_rt_slot::Returned::into_inner);
        }
        let mut writer = self.at_rest.take().ok_or_else(|| {
            PrepareError::failed("a tap has one processor at a time, and one is still alive")
        })?;
        begin(&mut writer);
        let (mut sender, receiver) = slot();
        if let Err(writer) = sender.send(writer) {
            self.at_rest = Some(writer);
            return Err(PrepareError::failed("the tap could not hand its rings on"));
        }
        self.lent = Some(sender);
        Ok(receiver)
    }
}
