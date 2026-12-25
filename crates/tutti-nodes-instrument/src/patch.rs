//! [`InstrumentPatch`] and [`PatchReader`], what an [`Instrument`](crate::Instrument) starts its
//! notes by and what its voices read each block.

use core::num::NonZeroUsize;

use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_voice_allocation::{NoteVoice, Patch};

use crate::voice::InstrumentVoice;

/// What an [`Instrument`](crate::Instrument) of voices `V` is made with: it says which voices a
/// note starts, and gives the voices their [`Context`](tutti_voice_allocation::NoteVoice::Context).
///
/// Every [`Patch`] that is `Clone` is one for voices whose context is `()`. A patch whose sound
/// the control side changes while the node renders implements this itself, as
/// `tutti-nodes-soundfont`'s does.
pub trait InstrumentPatch<V: InstrumentVoice>: Send + 'static {
    /// The processor's side of the patch.
    type Reader: PatchReader<V>;

    /// The processor's side, for an instrument of `polyphony` voices. It is called from
    /// `Node::prepare`, so it may allocate, and it builds its readers of published cells through
    /// `cx`.
    ///
    /// # Errors
    ///
    /// [`PrepareError`], where the patch has no reader to give.
    fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<Self::Reader, PrepareError>;
}

/// The processor's side of an [`InstrumentPatch`]. No method may allocate, free, lock or wait.
pub trait PatchReader<V: InstrumentVoice>: Send + 'static {
    /// Calls `block` once, with the patch that starts this block's notes and the context its
    /// voices read. Both are one reading: a voice the patch starts reads that context.
    fn read<R>(&mut self, block: impl FnOnce(&dyn Patch, &V::Context) -> R) -> R;

    /// Told after each block the voices that sound a note, at most as many as the polyphony: what
    /// of the context is still read.
    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a V>)
    where
        V: 'a,
    {
        let _ = voices;
    }

    /// Whether the patch or the context changed since the last [`read`](Self::read), so that a
    /// node that reported idle is to be called
    /// ([`Processor::wakes`](tutti_graph_node::Processor::wakes)).
    fn wakes(&mut self) -> bool {
        false
    }
}

impl<V, P> InstrumentPatch<V> for P
where
    V: InstrumentVoice + NoteVoice<Context = ()>,
    P: Patch + Clone + Send + 'static,
{
    type Reader = Self;

    fn reader(&self, _: &mut PrepareContext<'_>, _: NonZeroUsize) -> Result<Self, PrepareError> {
        Ok(self.clone())
    }
}

impl<V, P> PatchReader<V> for P
where
    V: InstrumentVoice + NoteVoice<Context = ()>,
    P: Patch + Send + 'static,
{
    fn read<R>(&mut self, block: impl FnOnce(&dyn Patch, &()) -> R) -> R {
        block(self, &())
    }
}
