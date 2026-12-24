//! [`InstrumentVoice`], what an [`Instrument`](crate::Instrument) asks of its voices.

use tutti_buffers::Float;
use tutti_units::SampleRate;
use tutti_voice_allocation::NoteVoice;

use crate::modulation::Modulation;

/// A voice an [`Instrument`](crate::Instrument) renders a span at a time.
///
/// The instrument builds `polyphony` voices as clones of the one it is made with, prepares each
/// for the graph's rate, and reuses them. [`NoteVoice`] is what the note logic tells a voice;
/// this is what the instrument asks of it to make sound. No method but [`prepare`](Self::prepare)
/// may allocate, lock or wait.
pub trait InstrumentVoice: NoteVoice<Context = ()> + Clone + Send + 'static {
    /// Sets the sample rate the voice renders at, and leaves it at rest.
    fn prepare(&mut self, rate: SampleRate);

    /// Writes the note's next `out.len()` frames to `out`, with `modulation`, what its channel
    /// does to it, on it. The frames do not depend on how they are cut into calls. A voice at
    /// rest writes zeros.
    fn render<F: Float>(&mut self, modulation: &Modulation, out: &mut [F]);

    /// Whether the note has ended: every frame from here on is zero, until the next
    /// [`start`](NoteVoice::start). The instrument then frees the voice.
    fn is_at_rest(&self) -> bool;
}
