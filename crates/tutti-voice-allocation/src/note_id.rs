//! [`NoteId`], which tells apart notes with the same note number.

use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;

/// A number that identifies one sounding note, so two notes with the same note
/// number can be told apart (to bend one of them, say).
///
/// MIDI 2.0 messages carry no note id, so by default a note's id is computed
/// from its channel and note number: `channel * 128 + note`
/// ([`from_channel_note`](Self::from_channel_note)), and
/// [`channel_note`](Self::channel_note) recovers the pair. A note that needs an
/// id of its own takes one above
/// [`MAX_CHANNEL_NOTE`](Self::MAX_CHANNEL_NOTE)
/// ([`next_minted`](Self::next_minted)); those name no channel and note.
///
/// # Examples
///
/// ```
/// use tutti_midi1::MidiChannel;
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_voice_allocation::NoteId;
///
/// let channel = MidiChannel::new(2).unwrap();
/// let note = NoteNumber::new(60).unwrap();
/// let id = NoteId::from_channel_note(channel, note);
/// assert_eq!(id, NoteId::from(2 * 128 + 60));
/// assert_eq!(id.channel_note(), Some((channel, note)));
/// assert_eq!(NoteId::FIRST_MINTED.channel_note(), None);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct NoteId(u32);

impl NoteId {
    /// The largest id a `(channel, note)` pair names: channel 16, note 127.
    pub const MAX_CHANNEL_NOTE: Self = Self(15 * 128 + 127);

    /// The first id a minting allocator hands out: one above
    /// [`MAX_CHANNEL_NOTE`](Self::MAX_CHANNEL_NOTE).
    pub const FIRST_MINTED: Self = Self(Self::MAX_CHANNEL_NOTE.0 + 1);

    /// The id of `note` on `channel`: `channel * 128 + note`.
    #[inline]
    #[must_use]
    pub fn from_channel_note(channel: MidiChannel, note: NoteNumber) -> Self {
        Self(u32::from(channel.get()) * 128 + u32::from(note.get()))
    }

    /// The pair this id names, or `None` for a minted id (above
    /// [`MAX_CHANNEL_NOTE`](Self::MAX_CHANNEL_NOTE)).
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

    /// The id minted after this one: one more, and past `u32::MAX` the first
    /// above the pairs again ([`FIRST_MINTED`](Self::FIRST_MINTED)), so a
    /// minted id never becomes a pair's.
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
    /// An id as it was stored or minted. One above
    /// [`MAX_CHANNEL_NOTE`](NoteId::MAX_CHANNEL_NOTE) names no pair.
    fn from(raw: u32) -> Self {
        Self(raw)
    }
}

impl From<NoteId> for u32 {
    fn from(id: NoteId) -> Self {
        id.0
    }
}
