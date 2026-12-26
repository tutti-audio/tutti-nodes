//! [`Transpose`].

use tutti_midi1::channel_voice::NoteNumber;
use tutti_ump::Address;

use crate::effect::NoteEffect;
use crate::ledger::NoteMap;

/// Every note moved by a number of semitones.
///
/// A note whose number leaves 0 to 127 is dropped with its per-note messages, and counted. So is
/// one whose Attribute Pitch 7.9 leaves the pitch range; that attribute and Registered Per-Note
/// Controller #3 (Pitch 7.25) move with the number, as a note whose pitch they set does not
/// follow its number (M2-104 section 7.4.15). A sounding note keeps the shift it started with.
/// What else it keeps to is [`NoteLedger`](crate::NoteLedger)'s.
///
/// ```
/// use tutti_midi_effects::{Transpose, Transposition};
/// use tutti_ump::Ump;
///
/// let mut transpose = Transpose::new(64, Transposition(12));
/// let mut out = Vec::new();
/// let mut emit = |packet| {
///     out.push(packet);
///     true
/// };
/// // MIDI 1.0 Note On of note 60, then the shift changes, then its Note Off.
/// transpose.receive(Ump::masked([0x2090_3C64, 0, 0, 0]), &mut emit);
/// transpose.set_settings(Transposition(-12));
/// transpose.receive(Ump::masked([0x2080_3C00, 0, 0, 0]), &mut emit);
/// // Both are of note 72.
/// assert_eq!(out, [0x2090_4864, 0x2080_4800].map(|w| Ump::masked([w, 0, 0, 0])));
/// ```
pub type Transpose = NoteEffect<Transposition>;

/// A shift in semitones, the settings of [`Transpose`].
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
