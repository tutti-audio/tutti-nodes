//! [`Transpose`].

use tutti_midi1::channel_voice::NoteNumber;
use tutti_ump::Address;

use crate::effect::NoteEffect;
use tutti_ump::sender::NoteMap;

/// Moves every note up or down by a number of semitones.
///
/// A *semitone* is one step of a piano keyboard, and a *note number* (0 to 127) counts them: 60 is
/// middle C. This is a [`NoteEffect`] whose settings are a [`Transposition`].
///
/// A sounding note keeps the shift it started with. A note whose number leaves 0 to 127 is dropped
/// with its per-note messages, and counted. What else it keeps to is
/// [`Relay`](tutti_ump::sender::Relay)'s.
///
/// # A note that carries its own pitch
///
/// A MIDI 2.0 note can say its pitch apart from its number: the Attribute Pitch 7.9, or Registered
/// Per-Note Controller #3 (Pitch 7.25). Such a note does not follow its number (M2-104 section
/// 7.4.15), so both move with the number. A note whose attribute would leave the pitch range is
/// dropped, and counted.
///
/// # Examples
///
/// The shift changes while a note sounds, and its Note Off still ends the right note:
///
/// ```
/// use tutti_midi_effects::{Transpose, Transposition};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let mut transpose = Transpose::new(64, Transposition(12));
/// let mut out = Vec::new();
/// let mut emit = |packet| {
///     out.push(packet);
///     true
/// };
/// transpose.receive(on(60), &mut emit);
/// transpose.set_settings(Transposition(-12));
/// transpose.receive(off(60), &mut emit);
/// assert_eq!(out, [on(72), off(72)]);
/// ```
pub type Transpose = NoteEffect<Transposition>;

/// A shift in semitones, the settings of [`Transpose`].
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::Transposition;
///
/// assert_eq!(Transposition::default(), Transposition(0));
/// let fifth_down = Transposition(-7);
/// assert_eq!(fifth_down.0, -7);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Transposition(pub i8);

impl NoteMap for Transposition {
    fn note(&self, _: Address, note: NoteNumber) -> Option<NoteNumber> {
        u8::try_from(i16::from(note.get()) + i16::from(self.0))
            .ok()
            .and_then(NoteNumber::new)
    }
}
