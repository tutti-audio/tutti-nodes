//! [`InstrumentPatch`] and [`PatchReader`], what an [`Instrument`](crate::Instrument) starts its
//! notes by and what its voices read each block.

use core::num::NonZeroUsize;

use tutti_graph_node::{BackgroundWork, PrepareContext, PrepareError};
use tutti_units::Frame;
use tutti_voice_allocation::{NoteVoice, Patch};

use crate::voice::InstrumentVoice;

/// What says which voices a note starts, and gives those voices what they read besides the note.
///
/// That extra data is the voices' [`Context`](tutti_voice_allocation::NoteVoice::Context), such as
/// a bank of samples.
///
/// You rarely implement this. Every [`Patch`] that is `Clone` already is one, for voices whose
/// context is `()`, such as [`MelodicPatch`](crate::MelodicPatch). Implement it where another
/// thread changes the sound while the node plays, as `tutti-nodes-soundfont` does.
pub trait InstrumentPatch<V: InstrumentVoice>: Send + 'static {
    /// The patch's half on the audio thread.
    type Reader: PatchReader<V>;

    /// Makes the half of the patch that lives on the audio thread, for `polyphony` voices.
    ///
    /// It is called from `Node::prepare`, so it may allocate, and it registers its readers of
    /// shared data through `cx`. See [`MelodicPatch`](crate::MelodicPatch) for a patch that needs
    /// none of this.
    ///
    /// # Errors
    ///
    /// Returns [`PrepareError`] where the patch has no reader to give.
    fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<Self::Reader, PrepareError>;

    /// Returns the work the last [`reader`](Self::reader) needs done off the audio thread, such
    /// as reading a file, or `None`, the default, where it needs none.
    ///
    /// The node hands it on from [`Node::take_work`](tutti_graph_node::Node::take_work), once
    /// for each `prepare`.
    ///
    /// # Examples
    ///
    /// A patch with no work of its own:
    ///
    /// ```
    /// use tutti_nodes_instrument::{InstrumentPatch, MelodicPatch, SynthVoice};
    ///
    /// let mut patch = MelodicPatch;
    /// assert!(InstrumentPatch::<SynthVoice>::take_work(&mut patch).is_none());
    /// ```
    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        None
    }
}

/// What gives voices data that arrives while they play, such as pages of a sample read from disk.
///
/// `()` gives nothing, which suits most voices. No method may allocate, free, lock or wait, except
/// where a node renders offline.
pub trait VoiceFeed<V> {
    /// Returns the most frames to render between two calls of [`before_render`](Self::before_render).
    ///
    /// `None`, the default, means a whole stretch between two events. The voices' output must not
    /// depend on it.
    fn max_frames(&self) -> Option<NonZeroUsize> {
        None
    }

    /// Called before frames are rendered, with every voice of the instrument, sounding or not.
    ///
    /// See [`render_voice`](Self::render_voice) for an example of a feed.
    fn before_render(&mut self, voices: &mut dyn Iterator<Item = &mut V>) {
        let _ = voices;
    }

    /// Renders `voice` by calling `render` with it, once.
    ///
    /// A feed lends the voice its data for that call only: it gives it before `render` and takes it
    /// back after.
    ///
    /// # Examples
    ///
    /// A feed that counts the calls:
    ///
    /// ```
    /// use tutti_nodes_instrument::VoiceFeed;
    ///
    /// struct Count(usize);
    ///
    /// impl VoiceFeed<u8> for Count {
    ///     fn render_voice(&mut self, voice: &mut u8, render: &mut dyn FnMut(&mut u8)) {
    ///         self.0 += 1;
    ///         render(voice);
    ///     }
    /// }
    ///
    /// let mut feed = Count(0);
    /// feed.render_voice(&mut 7, &mut |voice| assert_eq!(*voice, 7));
    /// assert_eq!(feed.0, 1);
    /// ```
    fn render_voice(&mut self, voice: &mut V, render: &mut dyn FnMut(&mut V)) {
        render(voice);
    }
}

impl<V> VoiceFeed<V> for () {}

/// The half of an [`InstrumentPatch`] on the audio thread.
///
/// No method may allocate, free, lock or wait.
pub trait PatchReader<V: InstrumentVoice>: Send + 'static {
    /// Calls `block` once, with what this block needs: the patch, the context and the feed.
    ///
    /// `first` is the block's first frame of the node's output. A reader that tells your program
    /// since which frame it has been playing something counts from it.
    ///
    /// The patch starts this block's notes, the voices read the context, and the feed supplies
    /// them. Patch and context are one reading: a voice the patch starts reads that context. Every
    /// `Clone` [`Patch`] implements this with `()` for both; see [`InstrumentPatch`].
    fn read<R>(
        &mut self,
        first: Frame,
        block: impl FnOnce(&dyn Patch, &V::Context, &mut dyn VoiceFeed<V>) -> R,
    ) -> R;

    /// Told after each block which voices are sounding a note.
    ///
    /// There are at most as many as the polyphony. A reader uses this to know which data is still
    /// in use.
    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a V>)
    where
        V: 'a,
    {
        let _ = voices;
    }

    /// Returns whether the patch or its context changed since the last [`read`](Self::read).
    ///
    /// An idle node is then run again ([`Processor::wakes`](tutti_graph_node::Processor::wakes)).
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
    fn read<R>(
        &mut self,
        _: Frame,
        block: impl FnOnce(&dyn Patch, &(), &mut dyn VoiceFeed<V>) -> R,
    ) -> R {
        block(self, &(), &mut ())
    }
}
