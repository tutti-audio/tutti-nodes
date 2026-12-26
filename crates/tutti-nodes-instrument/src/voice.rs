//! [`InstrumentVoice`], what an [`Instrument`](crate::Instrument) asks of its voices.

use tutti_buffers::Float;
use tutti_units::{SampleRate, Samples};
use tutti_voice_allocation::NoteVoice;

use crate::channel::VoiceChannel;

/// The planes a voice writes its note to, each as long as the span: the left and right of the
/// main output, of the reverb send and of the chorus send. All are zero when a voice is given
/// them.
#[derive(Debug)]
pub struct VoiceOutputs<'a, F> {
    /// The note.
    pub main: [&'a mut [F]; 2],
    /// What the note sends to the device's reverb.
    pub reverb: [&'a mut [F]; 2],
    /// What the note sends to the device's chorus.
    pub chorus: [&'a mut [F]; 2],
}

impl<F> VoiceOutputs<'_, F> {
    /// The frames of the span.
    #[must_use]
    pub fn len(&self) -> usize {
        self.main[0].len()
    }

    /// Whether the span has no frame.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A voice an [`Instrument`](crate::Instrument) renders a span at a time.
///
/// The instrument builds `polyphony` voices as clones of the one it is made with, prepares each
/// for the graph's rate, and reuses them. [`NoteVoice`] is what the note logic tells a voice;
/// this is what the instrument asks of it to make sound. No method but [`prepare`](Self::prepare)
/// may allocate, lock or wait.
///
/// # Writing a voice
///
/// - **The note.** [`NoteVoice`] starts, moves, releases and damps it, and gives it its
///   per-note values. [`NoteVoice::recapture`] is for a voice with a level to return to; the
///   default ignores it.
/// - **The context.** [`NoteVoice::Context`] is what the voice reads besides its note, `()` for
///   none: [`start`](NoteVoice::start) and [`render`](Self::render) are given the block's, which
///   the instrument's [`InstrumentPatch`](crate::InstrumentPatch) has.
/// - **The channel.** [`render`](Self::render) is given a [`VoiceChannel`] with each span: the
///   pitch and modulation the channel gives its notes, its whole
///   [`ControllerState`](tutti_voice_allocation::ControllerState), and what Key-Based Instrument Control set of
///   the key. The values hold for the span; a message ends a span, so it is heard from its
///   frame. A voice smooths what would step.
/// - **The outputs.** A voice writes its note in stereo and writes its sends, since how much of a
///   note goes to an effect can be the sound's own. The instrument sums every voice's planes,
///   applies Master Volume and the level cell to them, and applies nothing else: a controller
///   the voice does not read does nothing to its sound.
/// - **The laws.** A voice with one signal and no level, pan or sends of its own keeps a
///   [`ChannelStrip`](crate::ChannelStrip), writes its signal to `out.main[0]` and calls
///   [`apply`](crate::ChannelStrip::apply), which gives General MIDI 2's Volume, Expression,
///   Pan, sends and Key-Based controls.
/// - **Fades.** A note silenced at once is rendered for [`CUT_FADE`](crate::CUT_FADE) frames
///   more, which the instrument fades, with its channel's state and key controls as the note
///   last had them.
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
pub trait InstrumentVoice: NoteVoice + Clone + Send + 'static {
    /// Sets the sample rate the voice renders at, and leaves it at rest.
    fn prepare(&mut self, rate: SampleRate);

    /// Gives the voice its number among the instrument's voices, `0..polyphony`, once, after
    /// [`prepare`](Self::prepare) and on the same thread: what a [`VoiceFeed`](crate::VoiceFeed)
    /// knows it by. A voice that reads nothing fed ignores it.
    fn number(&mut self, number: usize) {
        let _ = number;
    }

    /// The frames the voice has given without what it reads, since it was made: a count that only
    /// grows, which the instrument adds to
    /// [`InstrumentReadings::missing`](crate::InstrumentReadings::missing). Zero for a voice
    /// that is never late.
    fn missing(&self) -> Samples {
        Samples::ZERO
    }

    /// Writes the note's next [`out.len()`](VoiceOutputs::len) frames to `out`, as `channel`
    /// and `context` have them. The frames do not depend on how they are cut into calls. A voice
    /// at rest writes zeros, or nothing.
    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        context: &Self::Context,
        out: VoiceOutputs<'_, F>,
    );

    /// Whether the note has ended: every frame from here on is zero, until the next
    /// [`start`](NoteVoice::start). The instrument then frees the voice.
    fn is_at_rest(&self) -> bool;
}
