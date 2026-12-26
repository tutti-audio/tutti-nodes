//! [`NoteId`], which tells apart notes with the same note number.

use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;

/// A number that names one sounding note.
///
/// Two notes with the same note number can then be told apart, for instance to bend one of
/// them. MIDI 2.0 messages carry no such number, so a note's id is usually computed from its
/// channel and note number: `channel * 128 + note`. A note that needs an id of its own takes
/// one above [`MAX_CHANNEL_NOTE`](Self::MAX_CHANNEL_NOTE), which names no channel and note.
///
/// # Examples
///
/// ```
/// use tutti_midi1::MidiChannel;
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_voice_allocation::NoteId;
///
/// let channel = MidiChannel::new(2).unwrap();
/// let middle_c = NoteNumber::new(60).unwrap();
///
/// let id = NoteId::from_channel_note(channel, middle_c);
/// assert_eq!(id, NoteId::from(2 * 128 + 60));
/// assert_eq!(id.channel_note(), Some((channel, middle_c)));
///
/// // An id of its own names no channel and note.
/// assert_eq!(NoteId::FIRST_MINTED.channel_note(), None);
/// assert_eq!(NoteId::FIRST_MINTED.next_minted(), NoteId::from(u32::from(NoteId::FIRST_MINTED) + 1));
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct NoteId(u32);

impl NoteId {
    /// The largest id that names a channel and note: channel 16, note 127.
    pub const MAX_CHANNEL_NOTE: Self = Self(15 * 128 + 127);

    /// The first id that names no channel and note.
    pub const FIRST_MINTED: Self = Self(Self::MAX_CHANNEL_NOTE.0 + 1);

    /// Returns the id of `note` on `channel`: `channel * 128 + note`.
    ///
    /// See [`NoteId`] for an example.
    #[inline]
    #[must_use]
    pub fn from_channel_note(channel: MidiChannel, note: NoteNumber) -> Self {
        Self(u32::from(channel.get()) * 128 + u32::from(note.get()))
    }

    /// Returns the channel and note of this id, or `None` if it names none.
    ///
    /// See [`NoteId`] for an example.
    #[inline]
    #[must_use]
    pub fn channel_note(self) -> Option<(MidiChannel, NoteNumber)> {
        if self.0 > Self::MAX_CHANNEL_NOTE.0 {
            return None;
        }
        let channel = u8::try_from(self.0 / 128).ok().and_then(MidiChannel::new)?;
        let note = u8::try_from(self.0 % 128).ok().and_then(NoteNumber::new)?;
        Some((channel, note))
    }

    /// Returns the next id of its own after this one.
    ///
    /// That is one more, and after `u32::MAX` it starts again at
    /// [`FIRST_MINTED`](Self::FIRST_MINTED). So it never turns into a channel and note.
    ///
    /// See [`NoteId`] for an example.
    #[inline]
    #[must_use]
    pub const fn next_minted(self) -> Self {
        match self.0.checked_add(1) {
            Some(raw) => Self(raw),
            None => Self::FIRST_MINTED,
        }
    }
}

impl From<u32> for NoteId {
    /// Makes an id from a number you stored before.
    fn from(raw: u32) -> Self {
        Self(raw)
    }
}

impl From<NoteId> for u32 {
    fn from(id: NoteId) -> Self {
        id.0
    }
}
