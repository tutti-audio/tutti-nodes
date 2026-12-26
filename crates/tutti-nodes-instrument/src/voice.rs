//! [`InstrumentVoice`], what an [`Instrument`](crate::Instrument) asks of its voices.

use tutti_buffers::Float;
use tutti_units::{SampleRate, Samples};
use tutti_voice_allocation::NoteVoice;

use crate::channel::VoiceChannel;

/// The buffers a voice writes its note to, all as long as the block it is asked for.
///
/// Each is a pair, left and right. All are zero when the voice gets them. See [`InstrumentVoice`]
/// for an example.
#[derive(Debug)]
pub struct VoiceOutputs<'a, F> {
    /// The note.
    pub main: [&'a mut [F]; 2],
    /// What the note sends to the reverb.
    pub reverb: [&'a mut [F]; 2],
    /// What the note sends to the chorus.
    pub chorus: [&'a mut [F]; 2],
}

impl<F> VoiceOutputs<'_, F> {
    /// Returns the number of frames to write.
    #[must_use]
    pub fn len(&self) -> usize {
        self.main[0].len()
    }

    /// Returns whether there is no frame to write.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A voice: the sound of one note of an [`Instrument`](crate::Instrument).
///
/// Implement it to give an instrument a sound of your own. The instrument clones the voice it is
/// made with, once for each note that can sound at once, prepares each for the graph's sample rate,
/// and reuses them.
///
/// The work is split over two traits. [`NoteVoice`] is what the note logic tells a voice: start,
/// release, damp. This trait is what makes sound. No method but [`prepare`](Self::prepare) may
/// allocate, lock or wait.
///
/// # Examples
///
/// A voice that gives a constant signal while its key is down. A
/// [`ChannelStrip`](crate::ChannelStrip) applies the channel's volume and pan:
///
/// ```
/// use tutti_buffers::Float;
/// use tutti_nodes_instrument::{ChannelStrip, InstrumentVoice, VoiceChannel, VoiceOutputs};
/// use tutti_ump::midi2::Velocity;
/// use tutti_ump::midi1::channel_voice::NoteNumber;
/// use tutti_units::{Amplitude, SampleRate, Semitones};
/// use tutti_voice_allocation::{Glide, NoteStart, NoteVoice};
///
/// /// A constant signal while the key is down.
/// #[derive(Clone, Default)]
/// struct Click {
///     on: bool,
///     strip: ChannelStrip,
/// }
///
/// impl NoteVoice for Click {
///     type Context = ();
///
///     fn start(&mut self, _: &NoteStart, (): &()) {
///         self.on = true;
///         self.strip.restart();
///     }
///     fn retarget(&mut self, _: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) {}
///     fn tune(&mut self, _: Semitones) {}
///     fn release(&mut self, _: Velocity) {
///         self.on = false;
///     }
///     fn damp(&mut self) {
///         self.on = false;
///     }
///     fn level(&self) -> Amplitude {
///         Amplitude::UNITY
///     }
/// }
///
/// impl InstrumentVoice for Click {
///     fn prepare(&mut self, rate: SampleRate) {
///         self.on = false;
///         self.strip = ChannelStrip::new(rate);
///     }
///
///     fn render<F: Float>(
///         &mut self,
///         channel: &VoiceChannel<'_>,
///         (): &(),
///         mut out: VoiceOutputs<'_, F>,
///     ) {
///         if self.on {
///             out.main[0].fill(F::from_design(0.5));
///         }
///         self.strip.apply(channel, &mut out);
///     }
///
///     fn is_at_rest(&self) -> bool {
///         !self.on
///     }
/// }
/// ```
///
/// # Writing a voice
///
/// **The note.** [`NoteVoice`] starts, moves, releases and damps the voice, and gives it its
/// per-note values. [`NoteVoice::recapture`] is for a voice with a level to return to; the default
/// ignores it.
///
/// **The context.** [`NoteVoice::Context`] is what the voice reads besides its note, `()` for none.
/// [`start`](NoteVoice::start) and [`render`](Self::render) get the block's context from the
/// instrument's [`InstrumentPatch`](crate::InstrumentPatch).
///
/// **The channel.** [`render`](Self::render) gets a [`VoiceChannel`] each time: the channel's pitch
/// and modulation, its whole [`ControllerState`](tutti_voice_allocation::ControllerState), and what
/// Key-Based Instrument Control set of the key. The values do not change during a call, since a
/// message ends the stretch being rendered. A voice smooths what would step.
///
/// **The outputs.** A voice writes its note and its sends, since how much of a note goes to an
/// effect can be part of the sound. The instrument adds up the voices, applies Master Volume,
/// Balance and the level, and nothing else. A controller the voice does not read does nothing.
///
/// **The laws.** A voice with one signal and no volume, pan or sends of its own can keep a
/// [`ChannelStrip`](crate::ChannelStrip), write its signal to `out.main[0]` and call
/// [`apply`](crate::ChannelStrip::apply).
///
/// **Fades.** A note silenced at once is rendered for [`CUT_FADE`](crate::CUT_FADE) frames more,
/// which the instrument fades, with its channel's state and key controls as the note last had them.
pub trait InstrumentVoice: NoteVoice + Clone + Send + 'static {
    /// Sets the sample rate to render at, and leaves the voice at rest.
    ///
    /// See [`InstrumentVoice`] for an example.
    fn prepare(&mut self, rate: SampleRate);

    /// Tells the voice its number among the instrument's voices, from 0.
    ///
    /// Called once, after [`prepare`](Self::prepare), on the same thread. A
    /// [`VoiceFeed`](crate::VoiceFeed) can know a voice by it; a voice that is fed nothing ignores
    /// it. See [`VoiceFeed`](crate::VoiceFeed) for where it is used.
    fn number(&mut self, number: usize) {
        let _ = number;
    }

    /// Returns how many frames the voice has played without its data since it was made.
    ///
    /// The count only grows. The instrument adds it to
    /// [`InstrumentReadings::missing`](crate::InstrumentReadings::missing). Zero, the default, for
    /// a voice that is never late.
    fn missing(&self) -> Samples {
        Samples::ZERO
    }

    /// Writes the next [`out.len()`](VoiceOutputs::len) frames of the note to `out`.
    ///
    /// `channel` and `context` are what the channel and the patch say for these frames. The frames
    /// must not depend on how they are divided into calls. A voice at rest writes zeros, or
    /// nothing. See [`InstrumentVoice`] for an example.
    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        context: &Self::Context,
        out: VoiceOutputs<'_, F>,
    );

    /// Returns whether the note has ended: every frame from here on is zero.
    ///
    /// It stays so until the next [`start`](NoteVoice::start). The instrument then frees the voice.
    fn is_at_rest(&self) -> bool;
}
