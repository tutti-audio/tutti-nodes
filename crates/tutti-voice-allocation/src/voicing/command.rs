//! What comes in from a patch ([`Patch`]) and what goes out to the instrument ([`VoiceCommand`]).

use super::*;

/// A number that names one voice (one sound being made).
///
/// The allocator numbers voices as it starts them, so a later voice has a larger id. The numbers
/// are 64 bits wide and are never reused.
///
/// See [`VoiceAllocator`] for an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceId(pub(super) u64);

impl VoiceId {
    /// Creates the id with the number `id`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::VoiceId;
    ///
    /// assert_eq!(VoiceId::new(7).get(), 7);
    /// assert!(VoiceId::new(7) < VoiceId::new(8));
    /// ```
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    /// Returns the number.
    ///
    /// See [`new`](Self::new) for an example.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One voice that a note starts, as described by a [`Patch`].
///
/// A note may start several voices: two layers of a piano, or a left and a right sample. See
/// [`Patch`] for an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoiceSpec {
    /// The voice's *exclusive group*, or `None`.
    ///
    /// A new voice of a group ends the other voices of the same group and scope that other notes
    /// started, on any channel. A hi-hat closing stops the open one this way. The voices of one
    /// note never end each other.
    ///
    /// This needs [`VoiceConfig::exclusive_groups`]. On a Rhythm Channel (where each key is a
    /// different drum) the General MIDI 2 groups apply as well
    /// ([`VoiceConfig::rhythm_channels`]).
    pub group: Option<NonZeroU16>,
    /// Which groups are the same group: your own number, such as a preset's.
    ///
    /// Groups with different scopes have nothing to do with each other.
    pub scope: u32,
    /// Your own name for the voice, such as a region number.
    ///
    /// [`VoiceCommand::Start`] gives it back. A mono or legato channel also uses it to match
    /// layers: a new key takes over the voice with the same tag.
    pub tag: u32,
}

/// A slide in pitch from one key to another.
///
/// It starts at the pitch of `from` and reaches the new note's pitch after `time`, moving evenly
/// in pitch (General MIDI 2 section 3.3.3). Portamento On (Control Change 65) or a Portamento
/// Control (Control Change 84, M1 p.16) asks for one.
///
/// See [`VoiceAllocator::receive`] for an example.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    /// The key the slide starts from.
    ///
    /// The channel's pitch bend applies to it as to the new note.
    pub from: NoteNumber,
    /// How far that key is from its equal-tempered pitch on this channel.
    pub from_tune: Semitones,
    /// How long the slide takes, as the channel's Portamento Time says.
    pub time: Seconds,
}

/// What a [`Patch`] is told about a note, so that it can choose voices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strike {
    /// The note's channel, one of 16.
    pub channel: MidiChannel,
    /// The note number: which key, where 60 is middle C.
    pub key: NoteNumber,
    /// How hard the key was struck, at least 1.
    pub velocity: Velocity,
    /// The sound the channel plays: bank and program (General MIDI 2 sections 3.2 and 3.3.1).
    ///
    /// On a Rhythm Channel the program picks a drum set. See
    /// [`VoiceAllocator::program`].
    pub program: Program,
    /// Whether this is a Melody Channel or a Rhythm Channel (General MIDI 2 section 2.4).
    ///
    /// On a Rhythm Channel each key is a different drum.
    pub role: Role,
}

/// Says which voices a note starts.
///
/// This is where your instrument's sounds are chosen.
///
/// # Examples
///
/// A patch that plays two layers for every note:
///
/// ```
/// use tutti_voice_allocation::{Patch, Strike, VoiceSpec};
///
/// struct Layered;
///
/// impl Patch for Layered {
///     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
///         for tag in [0, 1] {
///             spec(VoiceSpec { group: None, scope: 0, tag });
///         }
///     }
/// }
/// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, Velocity};
/// # use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
///
/// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
/// let note_on = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::CENTER);
/// let commands = allocator.receive(MidiChannel::MIN, note_on, &Layered, |_| None);
/// assert_eq!(commands.len(), 2); // one `Start` for each layer
/// ```
pub trait Patch {
    /// Calls `spec` once for each voice that `strike` starts.
    ///
    /// A mono or legato channel calls it again when it goes back to a key that is still down, with
    /// the program the channel plays then. Only the first 32 voices of a note are used.
    ///
    /// See [`Patch`] for an example.
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec));
}

/// One thing your instrument must do with its voices.
///
/// [`VoiceAllocator::receive`] returns a list of them. Carry them out in order, and ignore one
/// that names a voice you no longer have.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VoiceCommand {
    /// Starts a voice.
    ///
    /// With `steal`, the new voice takes the place of that voice, which is cut. Without it, use a
    /// free voice.
    Start {
        /// The new voice's id.
        id: VoiceId,
        /// The note's channel.
        channel: MidiChannel,
        /// The note number: which key.
        key: NoteNumber,
        /// How far the key sounds from its equal-tempered pitch, in semitones.
        ///
        /// It comes from the channel's tuning program and Scale/Octave Tuning (MIDI Tuning
        /// Standard). Add it to the channel's own [`Retune`](Self::Retune). It is zero in equal
        /// temperament and on a Rhythm Channel.
        tune: Semitones,
        /// The pitch the note was told, which stands for its key and `tune`: a per-note pitch or
        /// bend it already has, or what its zone gives it. `None` for a note at its tuned key.
        own_pitch: Option<Semitones>,
        /// The pressure the note already has: [`ControlValue::MIN`] for none.
        pressure: ControlValue,
        /// How hard the key was struck, at least 1.
        velocity: Velocity,
        /// What the patch said about this voice.
        spec: VoiceSpec,
        /// The voice whose place the new one takes.
        steal: Option<VoiceId>,
        /// The slide it starts with, if Portamento is on or a Portamento Control is waiting.
        glide: Option<Glide>,
    },
    /// Moves a sounding voice to a new key without restarting it.
    ///
    /// A legato channel does this, and so does a Portamento Control that names a sounding key. If
    /// that voice was releasing, it leaves its release and sounds like a new one.
    Retarget {
        /// The voice.
        id: VoiceId,
        /// The new key.
        key: NoteNumber,
        /// The new key's tuning, as in [`Start`](Self::Start).
        tune: Semitones,
        /// The new note's own pitch, as in [`Start`](Self::Start).
        own_pitch: Option<Semitones>,
        /// The new note's pressure, as in [`Start`](Self::Start).
        pressure: ControlValue,
        /// The new velocity.
        velocity: Velocity,
        /// The slide to the new key, or `None` to jump there at once (M1 p.16).
        glide: Option<Glide>,
    },
    /// Lets a voice go into its release (the dying away after a key comes up).
    Release {
        /// The voice.
        id: VoiceId,
        /// How fast the key was let go.
        ///
        /// This is the Note Off's velocity. When a pedal or a reset lets the note go it is
        /// [`Velocity::CENTER`] (M2-104 Appendix D.3.1).
        velocity: Velocity,
    },
    /// Silences a voice at once, without a click, and frees it.
    ///
    /// All Sound Off does this, as does a General MIDI System message, within
    /// [`RESET_DEADLINE`](tutti_general_midi::system_message::RESET_DEADLINE). On a Rhythm Channel
    /// a drum of the same exclusive group does it too.
    Cut(VoiceId),
    /// Tells that every tuning was cleared and every voice muted: a General MIDI System message.
    ///
    /// It names no voice, and follows the [`Cut`](Self::Cut)s. An output that keeps showing a
    /// note's pitch after the note ended, such as a control voltage, shows the pitch of its key
    /// from now on, with the per-note controllers at their defaults. This holds for voices that
    /// ended before the message too. A voice that fades out as a [`Cut`](Self::Cut) asks need
    /// not move.
    ResetPitches,
    /// Lets a voice go into a short release of your own choosing.
    ///
    /// This is what an exclusive group does to its earlier voices (SF2 2.04 section 8.1.2,
    /// generator 57). The voice still exists until it has faded. The allocator counts it as
    /// released, so it is the first to be stolen. Only instruments with
    /// [`VoiceConfig::exclusive_groups`] get this command.
    Damp(VoiceId),
    /// The sustain pedal caught a voice that was releasing.
    ///
    /// Return the voice to its decay or sustain level if it is still louder than the sustain level;
    /// otherwise leave it releasing (General MIDI 2 section 3.3.7). Only instruments with
    /// [`VoiceConfig::redamper`] get this command.
    Recapture(VoiceId),
    /// Gives a value of a *per-note controller* to one voice (M2-104 section 7.4).
    ///
    /// MIDI 2.0 can move one note's pitch, pressure or other settings on its own. The command is
    /// sent when the message arrives, and also when a voice starts for each value the note already
    /// has. The pitch, pressure and third dimension of a note in an MPE zone come this way too.
    Control {
        /// The voice.
        id: VoiceId,
        /// Which controller, and its value.
        control: NoteControl,
    },
    /// Takes a value of its own from a note, such as at a Per-Note Management reset.
    ///
    /// `control` is what stands in its place: a pitch of its key, no pressure, a centred knob. A
    /// voice plays it as it plays a [`Control`](Self::Control); what only shows what a note was
    /// told shows nothing for it.
    Cleared {
        /// The voice.
        id: VoiceId,
        /// Which controller, and what stands in its place.
        control: NoteControl,
    },
    /// Changes the tuning of a voice that is already sounding.
    ///
    /// A real-time tuning message, or a change of tuning program or bank, sends this. It moves the
    /// pitch without restarting the note. Messages that are not real-time do not send it (MIDI
    /// Tuning Standard).
    Tune {
        /// The voice.
        id: VoiceId,
        /// The new tuning, as in [`Start`](Self::Start).
        tune: Semitones,
    },
    /// Moves the pitch of a whole channel.
    ///
    /// Every voice of the channel sounds `bend` away from its key. It is sent when a pitch bend,
    /// its range, a reset or a change of MPE zones reaches the channel.
    Retune {
        /// The channel.
        channel: MidiChannel,
        /// The pitch wheel's position times its range, plus the device's master tuning.
        ///
        /// A channel in an MPE zone gets zero: each of its notes is told its whole pitch.
        bend: Semitones,
    },
    /// Tells that a Program Change made a channel a Melody or a Rhythm Channel.
    ///
    /// Its programs are now that role's sounds.
    Role {
        /// The channel.
        channel: MidiChannel,
        /// Its new role.
        role: Role,
    },
}

/// What [`VoiceAllocator::apply_universal`] asks of you.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Response<'a> {
    /// What your instrument must do, in order.
    pub commands: &'a [VoiceCommand],
    /// A message to send back, or `None` if the one read asked for no answer.
    ///
    /// [`Addressed::payload`] turns it into bytes.
    pub reply: Option<Addressed>,
}
