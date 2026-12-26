//! [`NotePitch`], the pitch of one note.

use tutti_midi1::channel_voice::NoteNumber;
use tutti_units::Semitones;

use crate::Glide;

/// The pitch of one note, apart from what its channel adds: its key and the key's tuning, until
/// the note is told a pitch of its own, which replaces both.
///
/// Pitches are in semitones from Note Number 0, so middle C is 60. A voice makes one from
/// [`VoiceCommand::Start`](crate::VoiceCommand::Start), and a new one for a
/// [`Retarget`](crate::VoiceCommand::Retarget).
///
/// # Examples
///
/// ```
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_units::Semitones;
/// use tutti_voice_allocation::{Glide, NotePitch};
///
/// let key = |number| NoteNumber::new(number).unwrap();
/// // A note a quarter tone above middle C.
/// let mut pitch = NotePitch::new(key(60), Semitones::new(0.5));
/// assert_eq!(pitch.semitones(), Semitones::new(60.5));
///
/// // A glide from the C below starts 12.5 semitones under it.
/// let glide = Glide { from: key(48), from_tune: Semitones::new(0.0), time: Default::default() };
/// assert_eq!(pitch.glide_offset(glide), Semitones::new(-12.5));
///
/// // A pitch of its own replaces the key and its tuning.
/// pitch.tell(Semitones::new(62.25));
/// pitch.tune(Semitones::new(0.0));
/// assert_eq!(pitch.semitones(), Semitones::new(62.25));
/// assert_eq!(pitch.offset(), Semitones::new(2.25));
/// pitch.forget();
/// assert_eq!(pitch.semitones(), Semitones::new(60.0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotePitch {
    key: NoteNumber,
    tune: Semitones,
    told: Option<Semitones>,
}

impl NotePitch {
    /// Creates the pitch of a note of `key`, `tune` away from equal temperament, told no pitch of
    /// its own.
    ///
    /// See [`NotePitch`] for an example.
    #[must_use]
    pub const fn new(key: NoteNumber, tune: Semitones) -> Self {
        Self {
            key,
            tune,
            told: None,
        }
    }

    /// Returns the key.
    #[must_use]
    pub const fn key(&self) -> NoteNumber {
        self.key
    }

    /// Takes the key's new tuning ([`VoiceCommand::Tune`](crate::VoiceCommand::Tune)). A pitch
    /// the note was told still replaces it.
    pub fn tune(&mut self, tune: Semitones) {
        self.tune = tune;
    }

    /// Takes a pitch of the note's own ([`NoteControl::Pitch`](crate::NoteControl::Pitch)).
    pub fn tell(&mut self, pitch: Semitones) {
        self.told = Some(pitch);
    }

    /// Drops the pitch the note was told
    /// ([`VoiceCommand::ResetControls`](crate::VoiceCommand::ResetControls)).
    pub fn forget(&mut self) {
        self.told = None;
    }

    /// Returns the note's pitch, where a glide ends.
    #[must_use]
    pub fn semitones(&self) -> Semitones {
        self.told
            .unwrap_or_else(|| Semitones::new(f64::from(self.key.get()) + self.tune.get()))
    }

    /// Returns how far the note's pitch is from its key.
    #[must_use]
    pub fn offset(&self) -> Semitones {
        self.told.map_or(self.tune, |told| {
            Semitones::new(told.get() - f64::from(self.key.get()))
        })
    }

    /// Returns how far from the note's pitch `glide` starts: a voice adds this to the pitch and
    /// moves it to zero over [`Glide::time`].
    ///
    /// A glide starts at the pitch of its source key, whatever pitch the note has. A note may be
    /// told its own pitch just after it starts or is moved, so take this from the pitch the note
    /// has when the voice first renders: until then, take it again after
    /// [`tell`](Self::tell), [`tune`](Self::tune) or [`forget`](Self::forget). What the note is
    /// told later moves the whole glide.
    #[must_use]
    pub fn glide_offset(&self, glide: Glide) -> Semitones {
        let from = f64::from(glide.from.get()) + glide.from_tune.get();
        Semitones::new(from - self.semitones().get())
    }
}
