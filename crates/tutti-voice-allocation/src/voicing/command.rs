//! What comes in from a patch ([`Patch`]) and what goes out to the instrument ([`VoiceCommand`]).

use super::*;

/// A voice, named in the order the core started them. Ids only grow and are 64
/// bits wide, so two voices never share one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceId(pub(super) u64);

impl VoiceId {
    /// The voice numbered `id`. Every `u64` names a voice, so this is total.
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One voice a note becomes: what [`Patch::voices`] hands the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoiceSpec {
    /// Its exclusive group, `None` for none. A voice of a group, when it
    /// starts, ends every other voice of the same group and scope that a
    /// different strike started, on any channel. The voices one strike starts
    /// (a stereo pair) never end each other. On a Rhythm Channel the General
    /// MIDI 2 Drum Set's own groups are cut without one
    /// ([`VoiceConfig::rhythm_channels`]).
    pub group: Option<NonZeroU16>,
    /// What a group is scoped to: a plain id the patch chooses (a SoundFont
    /// gives its preset's number). Groups of different scopes are unrelated.
    pub scope: u32,
    /// The patch's own name for the voice (a region number), given back in
    /// [`VoiceCommand::Start`]. It is also how a mono or legato channel matches a
    /// prior voice to the same layer of the next key: equal tags are the same
    /// layer.
    pub tag: u32,
}

/// A glide a note starts or moves with: the voice's pitch starts at `from`'s
/// and reaches the note's own in `time`, at a constant rate in cents (a straight
/// line in pitch), as the channel's Portamento Time says (General MIDI 2 section
/// 3.3.3). It comes from Portamento On (CC 65) or a Portamento Control (CC 84,
/// M1 p.16: the key the subsequent note glides from).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    /// The key the glide leaves. Its pitch is the key's, with the channel's
    /// bend on it as on the note's own (pitch bend offsets the pitch used by
    /// both the Portamento Control starting note and the target Note-On).
    pub from: NoteNumber,
    /// How far the key it leaves sounds from equal temperament on this channel
    /// (its [MIDI Tuning](crate::VoiceCommand::Start::tune)).
    pub from_tune: Semitones,
    /// How long it takes to arrive.
    pub time: Seconds,
}

/// What a patch is told of a note when it chooses the voices it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strike {
    /// The note's channel.
    pub channel: MidiChannel,
    /// Its key.
    pub key: NoteNumber,
    /// Its velocity, at least 1.
    pub velocity: Velocity,
    /// The bank and program the channel plays (General MIDI 2 sections 3.2 and 3.3.1): on a
    /// Rhythm Channel the program is a Drum Set ([`VoiceAllocator::program`]).
    pub program: Program,
    /// Whether the channel is a Melody or a Rhythm Channel (General MIDI 2 section 2.4).
    pub role: Role,
}

/// A patch says which voices a note starts.
pub trait Patch {
    /// Calls `spec` once for each voice `strike` starts. A patch that starts one voice calls it
    /// once.
    ///
    /// A mono or legato channel asks again when it returns to a key that is down, with the
    /// program the channel plays then.
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec));
}

/// What the instrument must do, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VoiceCommand {
    /// Start a voice. With `steal`, in the slot that voice leaves, which it
    /// cuts; without, in a free slot.
    Start {
        /// The new voice.
        id: VoiceId,
        /// Its channel.
        channel: MidiChannel,
        /// Its key.
        key: NoteNumber,
        /// How far the key sounds from its equal-tempered pitch: what the
        /// channel's tuning program stores for it (MIDI Tuning Standard) and
        /// the channel's Scale/Octave offset, in semitones, on top of the
        /// channel's own [`Retune`](VoiceCommand::Retune). Zero in equal temperament
        /// and on a Rhythm Channel.
        tune: Semitones,
        /// The strike's velocity, at least 1.
        velocity: Velocity,
        /// What the patch said.
        spec: VoiceSpec,
        /// The voice it takes the slot of.
        steal: Option<VoiceId>,
        /// The glide it starts with, if the channel has Portamento on or a
        /// Portamento Control pending.
        glide: Option<Glide>,
    },
    /// Move a sounding voice to a new key without a new attack (legato, or the
    /// voice a Portamento Control names). A Portamento Control may name a voice
    /// that is releasing: it leaves its release and sounds as a struck one.
    Retarget {
        /// The voice.
        id: VoiceId,
        /// The new key.
        key: NoteNumber,
        /// The new key's tuning (see [`VoiceCommand::Start`]'s `tune`).
        tune: Semitones,
        /// The new velocity.
        velocity: Velocity,
        /// The glide to the new key, if there is one: the voice's pitch
        /// starts at the glide's key (an immediate jump there, M1 p.16) and
        /// reaches the new key's in the glide's time; without one it moves at
        /// once.
        glide: Option<Glide>,
    },
    /// Let a voice go into its release.
    Release {
        /// The voice.
        id: VoiceId,
        /// The release velocity: the note-off's, or [`Velocity::CENTER`]
        /// (M2-104 Appendix D.3.1's value for a MIDI 1.0 note-off) when a pedal
        /// or a panic let it go.
        velocity: Velocity,
    },
    /// Silence a voice at once, without a click, and free its slot: All Sound
    /// Off, a note of the voice's exclusive percussion group on a Rhythm
    /// Channel, and a General MIDI System message, which has it done within
    /// [`RESET_DEADLINE`](tutti_general_midi::system_message::RESET_DEADLINE).
    Cut(VoiceId),
    /// Let a voice go into a short release of the instrument's own choosing,
    /// whatever its envelope's release is and whatever holds it: the rapid
    /// termination of an exclusive class (SF2 2.04 section 8.1.2, generator
    /// 57). The voice still exists until it fades; the core counts it as
    /// released (so it is the first to give way), and a later note-off, pedal
    /// or panic has nothing left to release in it. Only a voice of an
    /// exclusive group is ever damped, so an instrument without
    /// [`VoiceConfig::exclusive_groups`] never sees this command.
    Damp(VoiceId),
    /// The damper caught a releasing voice ([`VoiceConfig::redamper`]): the
    /// voice returns to its envelope's decay or sustain if its level is above
    /// the sustain level, and is otherwise left to its release (GM2 section
    /// 3.3.7). The core counts it as kept by the pedal; a voice that ends
    /// anyway leaves the table as usual.
    Recapture(VoiceId),
    /// A per-note controller of a voice's Note Number took a value (M2-104
    /// section 7.4): sent when the message arrives, for each voice of that note
    /// that has not been detached, and when a voice starts, for each value the
    /// note already holds (a controller is persistent state, section 7.4.15.2).
    /// A zone note's pitch, pressure and third dimension come this way too, when
    /// they move (see the module docs).
    Control {
        /// The voice.
        id: VoiceId,
        /// The controller and its value.
        control: NoteControl,
    },
    /// A voice's per-note controllers return to their defaults (Per-Note
    /// Management Reset, section 7.4.5), whatever it keeps sounding.
    ResetControls(VoiceId),
    /// A sounding voice's tuning changed: its key now sounds `tune` from its
    /// equal-tempered pitch (see [`VoiceCommand::Start`]'s `tune`), moving with no
    /// new attack. Sent when a real-time tuning message or a Tuning Program or
    /// Bank Select reaches a note that sounds (MTS: the note is re-tuned instantly while it continues to sound), never
    /// for a non-real-time one.
    Tune {
        /// The voice.
        id: VoiceId,
        /// Its tuning.
        tune: Semitones,
    },
    /// A channel's pitch moved: its notes sound `bend` away from their keys.
    /// Sent for each channel a bend, its sensitivity or a reset reaches, and for
    /// each a change of zones moves; a channel of a zone has no `bend`.
    Retune {
        /// The channel.
        channel: MidiChannel,
        /// The wheel's position times the sensitivity, plus the device's master tuning.
        bend: Semitones,
    },
    /// A Program Change made a channel a Melody or a Rhythm Channel: its
    /// programs are now that role's sounds.
    Role {
        /// The channel.
        channel: MidiChannel,
        /// Its role.
        role: Role,
    },
}

/// What a Universal message did (see [`VoiceAllocator::apply_universal`]).
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Response<'a> {
    /// What the instrument must do, in order.
    pub commands: &'a [VoiceCommand],
    /// The message for the instrument to send back
    /// ([`Addressed::payload`]), or `None` when the one read asks for none.
    pub reply: Option<Addressed>,
}
