//! The note logic of an instrument, as one pure step.
//!
//! `VoiceAllocator::receive(channel, message, patch, level)` reads one channel voice
//! message and the voices that exist, and returns the [`VoiceCommand`]s the
//! instrument must carry out. It renders no audio, owns no voice and allocates
//! nothing after [`VoiceAllocator::new`]. What differs between instruments is a value
//! of [`VoiceConfig`] and a [`Patch`]; the logic below is the same for all of them.
//!
//! The core serves one Group's sixteen channels (M2-104 section 2.1.2: a Group's
//! channels are separate from every other Group's): an instrument that plays
//! one Group reads its messages and gives `receive` the channel, so no Group is
//! ever merged into these tables.
//!
//! Reading order: [`VoiceConfig`] (the declared differences), [`VoiceCommand`] (what comes
//! out), then `VoiceAllocator::receive`, which is the whole of it.
//!
//! # What the instrument tells the core
//!
//! The voices that exist, as a lookup: `level(id)` is the envelope level of the
//! voice `id` ([`Amplitude`]), or `None` when the instrument no longer has it.
//! The instrument keeps its voices in whatever order and structure it likes;
//! the core asks about its own notes by id and needs no list, no order and no
//! copy. It calls `level` on a note message only (never for a controller, a
//! bend or a pressure): a note whose voice has ended stays in the core's table
//! until then, so a command may name a voice that has since ended. The
//! instrument ignores a command for a voice it no longer has.
//!
//! # What the receiver decides
//!
//! Which notes sound, how each moves, what each channel has been told and what
//! a number's per-note messages reach is a General MIDI 2 receiver's with MPE
//! zones ([`tutti_general_midi::mpe::Receiver`]): Note Off, the damper and
//! Sostenuto, the all-off messages, Reset All Controllers, Mono and Poly, the
//! Legato Footswitch, Portamento and Portamento Control, the
//! [`ControllerState`] of each channel and the per-note state; which channels
//! are Rhythm Channels, what those do not respond to and which of their sounding
//! notes a note of an exclusive percussion group mutes; the MIDI Tuning
//! Standard's programs, the Master settings, which sounding notes a tuning
//! message moves, and the General MIDI System messages. A note is a strike
//! there, named by a [`NoteId`]; this crate gives each its voices and carries
//! what the receiver says to them.
//!
//! # MPE zones
//!
//! A channel is in a zone once an MPE Configuration Message
//! ([`receive`](VoiceAllocator::receive) reads it) or
//! [`VoiceAllocator::set_layout`] puts it there; a channel in none behaves as
//! without this section. The zones' own rules are the receiver's
//! ([`tutti_general_midi::mpe`]). What reaches the instrument:
//!
//! - **A zone note's pitch, pressure and third dimension** are
//!   [`VoiceCommand::Control`]s: [`NoteControl::Pitch`], [`NoteControl::Pressure`]
//!   and the registered Per-Note Controller Sound Controller 5. Each is the
//!   Member Channel's and the Manager Channel's together. The pitch is the whole
//!   of it: it replaces the key and its tune, and the channel adds nothing (a
//!   zone channel's [`channel_pitch`](VoiceAllocator::channel_pitch) is zero). A
//!   note told none sounds at its key and tune, with no pressure and a centred
//!   third dimension.
//! - **What a Manager Channel says of the zone** (the pedals, the all-off
//!   messages, its controllers) reaches every channel of the zone.
//! - **A Program Change** is the instrument's to apply, to the channels
//!   [`scope`](VoiceAllocator::scope) says it reaches.
//! - **A change of zones** cuts the voices of each channel that enters, leaves or
//!   moves, and sends its [`VoiceCommand::Retune`].
//!
//! # Active Sensing
//!
//! The core reads no clock. The caller passes the time of each Active Sensing
//! ([`VoiceAllocator::receive_active_sensing`]) and of any other input
//! ([`VoiceAllocator::receive_other`]), and calls
//! [`VoiceAllocator::on_timeout`] at [`VoiceAllocator::deadline`]; a silence of
//! over 330 ms turns every voice off.
//!
//! # Rules of this crate's own
//!
//! MIDI 1.0 does not say what a repeated key, a full pool, or a mono
//! instrument whose key is let go while another is still down should do. The
//! core's answers are named in [`Retrigger`], [`Steal`] and the mono rule below,
//! and are the same for every instrument that does not say otherwise.
//!
//! **Mono and legato play the last note** (the usual last-note priority):
//! releasing the sounding key while others are down returns to the most recent of
//! them (a legato instrument moves its voice there, a mono one restarts), and only
//! when no key is down does a release happen, subject to the pedals. A layered note
//! keeps its layers across keys: a prior voice is taken over by the new key's voice
//! with the same [`VoiceSpec::tag`].
//!
//! **Legato and glide follow M1 pp.14 to 17**, per channel: the Legato Footswitch
//! (CC 68) makes the channel [`Mode::Legato`] while it is down; a Portamento
//! Control (CC 84) names the source key of the next Note On on its channel (and
//! only that one), which then glides from it, or, with a voice sounding at the
//! source key (releasing or not), moves that voice with no new attack;
//! Portamento On (CC 65) glides a note from the key struck before it. The
//! [`Glide`] on a [`VoiceCommand::Start`] or [`VoiceCommand::Retarget`] says from which key
//! and for how long (the channel's Portamento Time). What a channel holds
//! besides notes is its [`ControllerState`].

use alloc::vec::Vec;
use core::num::{NonZeroU16, NonZeroUsize};

use tutti_general_midi::channel::Role;
use tutti_general_midi::controller_destination_setting::Routing;
use tutti_general_midi::key_based_instrument_control::Controls;
use tutti_general_midi::mpe::{Event, Receiver, Scope};
use tutti_general_midi::receiver::{Config, Event as Plain, InitializedMode, Program};
use tutti_general_midi::{INITIAL_VALUES, chorus, portamento_time, reverb};
use tutti_midi_set::Set;
use tutti_midi1::active_sensing::Monitor;
use tutti_midi1::channel_voice;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::receiver::{self as channel_notes, Overlap};
use tutti_midi1::{Instant, MidiChannel, U7};
use tutti_mpe::{Layout, Zones};
use tutti_ump::controller_state::{ControllerState, InitialValues};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::per_note::{NOTE_CONTROLS, NoteEvent};
use tutti_ump::receiver::{self as ump_receiver, NoteData};
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Amplitude, Losses, Seconds, Semitones};
use tutti_universal_sysex::device_control::master::Master;
use tutti_universal_sysex::receiver as universal_receiver;
use tutti_universal_sysex::tuning::{Capacity, KeyTable, NoSuchTuning};
use tutti_universal_sysex::{Addressed, DeviceId};

use crate::{Holds, NoteControl, NoteId, Phase};

const CHANNELS: usize = 16;

/// The most voices one note may start. A patch that asks for more is cut short.
const MAX_SPECS: usize = 32;

/// The Note Numbers of one channel.
const KEYS: usize = 128;

/// What the receiver says of the channel and of the notes, under the tuning.
type Heard = universal_receiver::Event<NoteId>;

/// A strike with a sound, as the channel note receiver reports it.
type Struck = channel_notes::Note<NoteId, NoteData>;

/// A voice, named in the order the core started them. Ids only grow and are 64
/// bits wide, so two voices never share one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoiceId(u64);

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

impl From<VoiceId> for u64 {
    fn from(id: VoiceId) -> Self {
        id.get()
    }
}

/// The instrument's answer to "does this voice still sound, and how loud":
/// its envelope level, `None` for a voice it no longer has.
type Levels<'a> = &'a dyn Fn(VoiceId) -> Option<Amplitude>;

/// How many voices sound for a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Any number, up to the polyphony.
    Poly,
    /// One note for each channel: a new key takes over the voices the channel
    /// has, with a new attack. M1 p.22 asks a Mono channel to play legato; this
    /// is for an instrument that chooses to retrigger.
    Mono,
    /// One note for each channel: a new key while one is down moves the voices
    /// to the new key without a new attack.
    Legato,
}

/// What a key struck again does while an earlier strike of it sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Retrigger {
    /// Releases the earlier strike's voices at once, whatever holds them.
    Replace,
    /// Leaves them sounding. Each Note Off then ends one strike, the oldest
    /// first.
    Layer,
}

/// How a voice is chosen to give way when every slot is taken. A voice already
/// released always goes before any one still kept open; among released voices the quietest
/// goes first. A strike never takes a voice it started itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Order {
    /// The one started longest ago.
    Oldest,
    /// The one started last.
    Newest,
    /// The one with the lowest envelope level.
    Quietest,
    /// The highest key.
    HighestNote,
    /// The lowest key.
    LowestNote,
}

/// What happens to a note when no slot is free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Steal {
    /// The note is dropped; nothing sounding is disturbed.
    Never,
    /// A sounding voice gives way, by [`Order`].
    By(Order),
}

/// The declared differences between instruments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceConfig {
    /// Poly, mono or legato: each channel's mode until a Mono or Poly Mode On
    /// (CC 126, 127) moves it. A channel a Mono Mode On made monophonic plays
    /// legato, unless this is [`Mode::Mono`].
    pub mode: Mode,
    /// A key struck again.
    pub retrigger: Retrigger,
    /// The most voices sounding at once.
    pub polyphony: NonZeroUsize,
    /// Who gives way when that is reached.
    pub steal: Steal,
    /// Whether a voice with a group number ends the others of its group and
    /// scope (see [`VoiceSpec`]). The exclusive percussion groups of General
    /// MIDI 2 on a Rhythm Channel apply whatever this is
    /// ([`rhythm_channels`](Self::rhythm_channels)).
    pub exclusive_groups: bool,
    /// Whether CC 66 holds the notes sounding when it goes down.
    pub sostenuto: bool,
    /// Whether the damper pressed after a Note Off takes the releasing voice
    /// again (GM2 section 3.3.7: pianos and related timbres). Off by default;
    /// a Rhythm Channel ignoring the damper never does. Which voices are of
    /// such a timbre is the patch's to know.
    pub redamper: bool,
    /// What a full pitch bend spans on a channel until RPN 0 says otherwise.
    pub bend_range: Semitones,
    /// What a full Per-Note Pitch Bend spans on a channel until RPN 0/7 says
    /// otherwise (M2-104 section 7.4.13 gives no default).
    pub per_note_bend_range: Semitones,
    /// The Rhythm Channels of the instrument's own mode (GM2 section 2.4),
    /// which the instrument marks: each key is a different sound there. On one:
    ///
    /// - a Note Off is ignored, but for the keys of the Drum Set the channel's
    ///   Program Change chose that General MIDI 2 names
    ///   ([`tutti_general_midi::percussion`], section 2.8.1);
    /// - a note of an exclusive percussion group of that Drum Set (the hi-hats,
    ///   the triangles) cuts the group's sounding notes before it starts
    ///   ([`VoiceCommand::Cut`], section 2.8.1). A patch names a
    ///   [group](VoiceSpec::group) only for what it adds to these;
    /// - the channel stays polyphonic (Mode 4 is for Melody Channels, section
    ///   2.5);
    /// - no key or master tuning moves a note (CA-025 asks that the message not
    ///   shift MIDI notes for key-based instruments; GM2 sections 4.2, 4.3 and
    ///   4.7);
    /// - with [`recommended_ignores`](Self::recommended_ignores), more.
    ///
    /// A Program Change with Bank 78H or 79H switches a channel of
    /// [`switchable_channels`](Self::switchable_channels) between Rhythm and
    /// Melody, which a [`VoiceCommand::Role`] tells. A General MIDI System On makes Channel 10
    /// the one Rhythm Channel (section 4.9), whatever these are; System Off
    /// returns to these.
    pub rhythm_channels: Set<MidiChannel>,
    /// The channels a Program Change with Bank 78H or 79H switches between
    /// Rhythm and Melody (GM2 section 3.3.1): Channels 10 and 11 unless the
    /// instrument says otherwise. Any other channel keeps the role its mode
    /// gives it.
    pub switchable_channels: Set<MidiChannel>,
    /// Whether Rhythm Channels also ignore what GM2 recommends they not respond
    /// to: the damper, Portamento On/Off, Sostenuto, Soft, the Sound
    /// Controllers, Modulation Depth, Pitch Bend and Channel Pressure, and RPN
    /// 0, 1, 2 and 5 (sections 3.3, 3.4, 3.6 and 3.7). On by default. The Soft
    /// pedal and the Sound Controllers are the instrument's to apply: it asks
    /// [`VoiceAllocator::ignores`] first.
    pub recommended_ignores: bool,
    /// How many tuning banks and programs the core holds for the MIDI Tuning
    /// Standard.
    pub tuning: Capacity,
    /// The device's own Device ID, which a dump request for it names and its
    /// reply carries: the one the instrument's
    /// [`Reader`](tutti_universal_sysex::universal::Reader) reads for.
    pub device: DeviceId,
}

/// Channels 10 and 11, as the bits of their numbers.
const CHANNELS_10_AND_11: Set<MidiChannel> = Set::from_bits(0b0000_0110_0000_0000).unwrap();

impl VoiceConfig {
    /// The polyphony of [`VoiceConfig::default`], [`mono`](Self::mono) and
    /// [`legato`](Self::legato): enough for a monophonic note's layers.
    pub const DEFAULT_POLYPHONY: NonZeroUsize = NonZeroUsize::new(8).unwrap();

    /// A polyphonic instrument of `polyphony` voices: a struck key again
    /// replaces its voice ([`Retrigger::Replace`]), the oldest voice gives way
    /// when the pool is full, there are no exclusive groups, CC 66 is the
    /// sostenuto, and a full bend spans General MIDI's 2 semitones (a per-note
    /// one 48).
    #[must_use]
    pub const fn poly(polyphony: NonZeroUsize) -> Self {
        Self {
            mode: Mode::Poly,
            retrigger: Retrigger::Replace,
            polyphony,
            steal: Steal::By(Order::Oldest),
            exclusive_groups: false,
            sostenuto: true,
            redamper: false,
            bend_range: Semitones::new(2.0),
            per_note_bend_range: Semitones::new(48.0),
            rhythm_channels: Set::EMPTY,
            switchable_channels: CHANNELS_10_AND_11,
            recommended_ignores: true,
            tuning: Capacity::DEFAULT,
            device: DeviceId::DEFAULT,
        }
    }

    /// [`poly`](Self::poly) in [`Mode::Mono`], with
    /// [`DEFAULT_POLYPHONY`](Self::DEFAULT_POLYPHONY) for a monophonic note's
    /// layers.
    #[must_use]
    pub const fn mono() -> Self {
        Self::poly(Self::DEFAULT_POLYPHONY).with_mode(Mode::Mono)
    }

    /// [`poly`](Self::poly) in [`Mode::Legato`], with
    /// [`DEFAULT_POLYPHONY`](Self::DEFAULT_POLYPHONY).
    #[must_use]
    pub const fn legato() -> Self {
        Self::poly(Self::DEFAULT_POLYPHONY).with_mode(Mode::Legato)
    }

    /// These rules with `mode`.
    #[must_use]
    pub const fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// These rules with `retrigger`.
    #[must_use]
    pub const fn with_retrigger(mut self, retrigger: Retrigger) -> Self {
        self.retrigger = retrigger;
        self
    }

    /// These rules with `polyphony` voices.
    #[must_use]
    pub const fn with_polyphony(mut self, polyphony: NonZeroUsize) -> Self {
        self.polyphony = polyphony;
        self
    }

    /// These rules with `steal`.
    #[must_use]
    pub const fn with_steal(mut self, steal: Steal) -> Self {
        self.steal = steal;
        self
    }

    /// These rules with exclusive groups on or off.
    #[must_use]
    pub const fn with_exclusive_groups(mut self, on: bool) -> Self {
        self.exclusive_groups = on;
        self
    }

    /// These rules with re-damper, or not: the damper pressed after a Note Off
    /// catches the releasing voice ([`VoiceCommand::Recapture`]).
    #[must_use]
    pub const fn with_redamper(mut self, on: bool) -> Self {
        self.redamper = on;
        self
    }

    /// These rules with CC 66 as the sostenuto, or not.
    #[must_use]
    pub const fn with_sostenuto(mut self, on: bool) -> Self {
        self.sostenuto = on;
        self
    }

    /// These rules with `range` as what a full pitch bend spans.
    #[must_use]
    pub const fn with_bend_range(mut self, range: Semitones) -> Self {
        self.bend_range = range;
        self
    }

    /// These rules with `range` as what a full Per-Note Pitch Bend spans.
    #[must_use]
    pub const fn with_per_note_bend_range(mut self, range: Semitones) -> Self {
        self.per_note_bend_range = range;
        self
    }

    /// These rules with `channels` as the Rhythm Channels
    /// ([`VoiceConfig::rhythm_channels`]).
    #[must_use]
    pub const fn with_rhythm_channels(mut self, channels: Set<MidiChannel>) -> Self {
        self.rhythm_channels = channels;
        self
    }

    /// These rules with `channels` switchable between Rhythm and Melody
    /// ([`VoiceConfig::switchable_channels`]).
    #[must_use]
    pub const fn with_switchable_channels(mut self, channels: Set<MidiChannel>) -> Self {
        self.switchable_channels = channels;
        self
    }

    /// These rules for the device `device`.
    #[must_use]
    pub const fn with_device(mut self, device: DeviceId) -> Self {
        self.device = device;
        self
    }

    /// These rules with Rhythm Channels ignoring what GM2 only recommends they
    /// ignore, or not ([`VoiceConfig::recommended_ignores`]).
    #[must_use]
    pub const fn with_recommended_ignores(mut self, on: bool) -> Self {
        self.recommended_ignores = on;
        self
    }
}

impl VoiceConfig {
    /// These rules with room for `capacity` tuning programs.
    #[must_use]
    pub const fn with_tuning_capacity(mut self, capacity: Capacity) -> Self {
        self.tuning = capacity;
        self
    }
}

impl Default for VoiceConfig {
    /// [`VoiceConfig::poly`] of [`DEFAULT_POLYPHONY`](VoiceConfig::DEFAULT_POLYPHONY) voices.
    fn default() -> Self {
        Self::poly(Self::DEFAULT_POLYPHONY)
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

#[derive(Debug, Clone, Copy)]
struct Note {
    id: VoiceId,
    /// The strike whose key it sounds, by the id the receiver knows it by. A
    /// return to a key that is down is that key's strike.
    note: NoteId,
    /// The message that started it (or last moved it).
    strike: u64,
    channel: MidiChannel,
    key: NoteNumber,
    group: Option<NonZeroU16>,
    scope: u32,
    tag: u32,
    released: bool,
    /// Already told to fade quickly: told only once.
    damped: bool,
    /// Whether the damper may take it again: not once a rule of this crate's own
    /// released it.
    recapturable: bool,
}

/// How a strike is placed on a Mono channel.
#[derive(Debug, Clone, Copy)]
struct Takeover {
    /// The receiver's note that had the sound, when it moves with no new attack.
    moving_from: Option<NoteId>,
    /// The Portamento Control's source key, which moves a releasing voice too.
    source: Option<NoteNumber>,
}

/// What a channel starts with: General MIDI 2's initial values, with a pitch wheel
/// that spans `bend_range`.
fn initial_values(bend_range: Semitones) -> InitialValues {
    InitialValues {
        bend_range,
        ..INITIAL_VALUES
    }
}

/// What the receiver is built with for `rules`.
fn receiver_config(rules: VoiceConfig) -> Config {
    // Room for every key of every channel down beside the sounding notes, so a
    // key with no voice keeps its place.
    let notes = rules.polyphony.saturating_add(CHANNELS * KEYS);
    Config::new(notes, rules.per_note_bend_range, rules.tuning)
        .with_mono_overlap(if rules.mode == Mode::Mono {
            Overlap::Retrigger
        } else {
            Overlap::Legato
        })
        .with_sostenuto(rules.sostenuto)
        .with_redamper(rules.redamper)
        .with_recommended_ignores(rules.recommended_ignores)
        .with_switchable_channels(rules.switchable_channels)
        .with_device(rules.device)
        .with_initialized_mode(InitializedMode {
            initial_values: initial_values(rules.bend_range),
            mono: rules.mode != Mode::Poly,
            rhythm_channels: rules.rhythm_channels,
        })
}

/// The note logic, under the zones' rules `L`. See the module docs.
#[derive(Debug)]
pub struct VoiceAllocator<L = Zones> {
    rules: VoiceConfig,
    /// Which notes sound, and how each moves, what each channel has been told
    /// and is, the per-note controllers, the tuning programs and the Master
    /// settings, each note known by its strike's id.
    receiver: Receiver<NoteId, L>,
    /// What the last message [`receive`](Self::receive) read reaches.
    scope: Option<Scope>,
    /// The Active Sensing of the input.
    sensing: Monitor,
    /// What the receiver said of the message being read.
    received: Vec<Event<NoteId>>,
    /// Sorted by id: voices are appended as they start.
    notes: Vec<Note>,
    next: u64,
    strike: u64,
    /// The id the next strike takes.
    minted: NoteId,
    /// The notes whose voices left the table in this step.
    retired: Vec<Retired>,
    /// The id of the note being started, which the voices it starts take.
    strike_note: NoteId,
    out: Vec<VoiceCommand>,
}

/// A note a voice left, and its channel.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Retired {
    channel: MidiChannel,
    note: NoteId,
}

impl Retired {
    /// The note `voice` sounds.
    fn from_note(voice: &Note) -> Self {
        Self {
            channel: voice.channel,
            note: voice.note,
        }
    }
}

impl<L: Layout> Clone for VoiceAllocator<L> {
    /// A copy with its tables as roomy as the original's: a derived clone
    /// would shrink them to their length, and `receive` must never grow them.
    fn clone(&self) -> Self {
        let mut notes = Vec::with_capacity(self.notes.capacity());
        notes.extend_from_slice(&self.notes);
        Self {
            rules: self.rules,
            receiver: self.receiver.clone(),
            scope: self.scope,
            sensing: self.sensing,
            received: Vec::with_capacity(self.received.capacity()),
            notes,
            next: self.next,
            strike: self.strike,
            minted: self.minted,
            retired: Vec::with_capacity(self.retired.capacity()),
            strike_note: self.strike_note,
            out: Vec::with_capacity(self.out.capacity()),
        }
    }
}

impl VoiceAllocator {
    /// A core for `rules`, in no zone, whose zones are MPE 1.1's. Allocates its
    /// tables; `receive` never does.
    #[must_use]
    pub fn new(rules: VoiceConfig) -> Self {
        Self::with_layout(rules, None)
    }

    /// The most packets [`chase`](Self::chase) writes
    /// ([`Receiver::CHASE_MESSAGES`](tutti_general_midi::mpe::Receiver::CHASE_MESSAGES)),
    /// under any zones' rules.
    pub const CHASE_MESSAGES: usize = Receiver::<NoteId, Zones>::CHASE_MESSAGES;
}

impl<L: Layout> VoiceAllocator<L> {
    /// A core for `rules` with `layout` as the zones its instrument configures,
    /// `None` for no zone: [`new`](VoiceAllocator::new) for other zones' rules
    /// than MPE 1.1's, such as the MIDI-CI MPE Profile's, or for an instrument
    /// that is in MPE mode from power-up (M1-100 section 2.2.2).
    /// [`reset`](Self::reset) returns to these zones. Allocates its tables;
    /// `receive` never does.
    #[must_use]
    pub fn with_layout(rules: VoiceConfig, layout: Option<L>) -> Self {
        let polyphony = rules.polyphony.get();
        let config = receiver_config(rules);
        // The core serves one Group, and gives the receiver its messages alone.
        let receiver = Receiver::new(Group::MIN, config).with_initialized_layout(layout);
        Self {
            receiver,
            scope: None,
            sensing: Monitor::new(),
            received: Vec::with_capacity(Receiver::<NoteId, L>::max_events(&config)),
            notes: Vec::with_capacity(polyphony + 1),
            // A change of a whole zone says each voice's pitch from its Member
            // and Manager Channels, its pressure and its third dimension, and
            // each channel's pitch.
            out: Vec::with_capacity(5 * polyphony + 3 * CHANNELS + MAX_SPECS * (2 + NOTE_CONTROLS)),
            rules,
            next: 1,
            strike: 0,
            minted: NoteId::FIRST_MINTED,
            retired: Vec::with_capacity(2 * polyphony + MAX_SPECS + 2),
            strike_note: NoteId::default(),
        }
    }

    /// Forgets every note, pedal, controller, bend, key that is down and per-note
    /// controller, returns to the zones [`with_layout`](Self::with_layout) was
    /// given (none after [`new`](VoiceAllocator::new)), whatever an MPE
    /// Configuration Message or [`set_layout`](Self::set_layout) has changed
    /// since, returns each channel to its role and mode in the
    /// instrument's own mode, forgets the Active Sensing, and returns the Master
    /// Volume, Balance and Tuning to their defaults: a fresh start, which keeps the
    /// tuning programs. No command is returned; the instrument returns its pitches
    /// to centre. Ids are not reused.
    pub fn reset(&mut self) {
        self.notes.clear();
        self.receiver.reset();
        self.scope = None;
        self.sensing = Monitor::new();
    }

    /// Forgets every note, pedal and key that is down, and keeps the channels'
    /// controllers and the per-note controllers: a channel's wheel, sensitivity
    /// and modulation, and what a Note Number was told, are controller state,
    /// which outlives its notes.
    /// No command is returned; the instrument ends its voices.
    pub fn forget_notes(&mut self) {
        self.notes.clear();
        self.receiver.forget_notes();
    }

    /// Writes what brings a fresh core of the same rules to this one's General
    /// MIDI status and channels, for the instrument that takes over
    /// ([`Receiver::chase`](tutti_general_midi::receiver::Receiver::chase)).
    /// Every packet is on `group`, and there are at most
    /// [`CHASE_MESSAGES`](Self::CHASE_MESSAGES) of them:
    ///
    /// - an MPE Configuration Message that turns off each zone
    ///   [`with_layout`](Self::with_layout) was given and this core no longer
    ///   has, then one for each zone, first, since entering one
    ///   resets a channel (zones no such message configures are given to the
    ///   successor with [`set_layout`](Self::set_layout) before the first
    ///   packet);
    /// - when a General MIDI System On is what the core last read (no System
    ///   Off or [`reset`](Self::reset) since), that message, as a SysEx7
    ///   packet to all devices;
    /// - among these, as SysEx7 packets, the effects, Controller Destination
    ///   Settings and Key-Based Instrument Controls that are not as they start;
    /// - MIDI 2.0 Channel Voice messages: each channel's `ControllerState`
    ///   (the controllers, pressure, wheel and registered controllers that
    ///   differ from that status's), the damper, Portamento On/Off, Hold 2 and
    ///   the Legato Footswitch that are down as Control Changes at 127, a waiting
    ///   Portamento Control, a Mono or Poly mode other than the status's as its
    ///   Mode message, and a Program Change with its bank for each channel whose
    ///   role or Drum Set the successor would not otherwise have;
    /// - each zone channel's Pitch Bend Sensitivity, mode, Pitch Bend, Channel
    ///   Pressure and CC 74.
    ///
    /// Feed the successor every packet in order: a Channel Voice message to
    /// [`receive`](Self::receive), and a SysEx7 packet through a
    /// [`Reader`](tutti_universal_sysex::universal::Reader) of `group` to
    /// [`apply_universal`](Self::apply_universal). Carry out the commands of
    /// both.
    ///
    /// **Not carried:** the notes (a sounding note is not struck again, so the
    /// successor has none to follow), the sostenuto's captured keys, the
    /// per-note controllers, the key a portamento glides from and the
    /// device's master volume, balance and tuning. A Melody Channel's program
    /// and bank are the instrument's: the core writes them only to move a
    /// channel between roles.
    pub fn chase(&self, group: Group, mut emit: impl FnMut(Ump)) {
        self.receiver.chase(|ump| match ump.decode() {
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                let address = Address {
                    group,
                    channel: address.channel,
                };
                emit(Message::Midi2ChannelVoice(address, voice).into());
            }
            Ok(Message::SysEx7(_, packet)) => emit(Message::SysEx7(group, packet).into()),
            // The receiver writes no other kind.
            _ => {}
        });
    }

    /// Reads a MIDI 1.0 Channel Voice message of `channel` as the MIDI 2.0 one
    /// [`receive`](Self::receive) takes, by the Default Translation (M2-104 Appendix
    /// D.3): a Note On at velocity 0 is a Note Off, a Control Change 88 prefixes
    /// the next velocity, and a registered parameter's Data Entry, Data
    /// Increment and Decrement (RP-018) come back as the value they make. `None`
    /// for a message that is part of a sequence not yet complete
    /// ([`Receiver::translate`](tutti_general_midi::mpe::Receiver::translate)).
    ///
    /// The selected parameter is kept from message to message, so a MIDI 1.0
    /// input gives this every message of its channel.
    pub fn translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        self.receiver.translate(channel, message)
    }

    /// Where `channel`'s pitch stands now: its wheel over its sensitivity, and
    /// the device's master tuning. What the last
    /// [`VoiceCommand::Retune`] for it said. Zero for a channel of a zone, whose
    /// notes are each told their whole pitch.
    #[must_use]
    pub fn channel_pitch(&self, channel: MidiChannel) -> Semitones {
        if self.manager_of(channel).is_some() {
            Semitones::new(0.0)
        } else {
            self.channel_voice().channel_pitch(channel)
        }
    }

    /// The zones in force, with the Pitch Bend Sensitivities the messages have
    /// set, or `None` for no zone.
    #[must_use]
    pub fn layout(&self) -> Option<&L> {
        self.receiver.zones().layout()
    }

    /// The channels the message of the last [`receive`](Self::receive) reaches:
    /// [`Scope::Conventional`] for a channel in no zone, [`Scope::Zone`] for a
    /// Manager Channel's (every channel whose [`layout`](Self::layout) gives
    /// that Manager), [`Scope::Member`] for a Member Channel's own, and `None`
    /// when the zone ignores it. An instrument that applies a message itself, a
    /// Program Change or a controller of its own, applies it to these.
    #[must_use]
    pub fn scope(&self) -> Option<Scope> {
        self.scope
    }

    /// Takes `layout` as the zones, `None` for no zone: what the instrument
    /// configured, or what the MPE Profile enabled. The voices of each channel
    /// that enters or leaves a zone, or moves to another, are cut, and its pitch
    /// told. The slice is valid until the next call.
    pub fn set_layout(&mut self, layout: Option<L>) -> &[VoiceCommand] {
        self.begin();
        let before = self.managers();
        let events = self.receiver.set_layout(layout);
        self.received.extend_from_slice(events);
        self.carry_out();
        self.retune_moved(before);
        self.finish();
        &self.out
    }

    /// An Active Sensing (`FEH`) arrived at `now`: from here input is expected
    /// before [`deadline`](Self::deadline). Returns the commands that turn every
    /// voice off when the silence before it was already too long.
    pub fn receive_active_sensing(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.receive_active_sensing(now);
        self.turn_voices_off(timed_out)
    }

    /// Any other input arrived at `now`: call it before [`receive`](Self::receive)
    /// or [`apply_universal`](Self::apply_universal) reads it. Returns the
    /// commands that turn every voice off when the silence before it was too
    /// long.
    pub fn receive_other(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.receive_other(now);
        self.turn_voices_off(timed_out)
    }

    /// When to call [`on_timeout`](Self::on_timeout), if no input arrives
    /// before. `None` while no Active Sensing has arrived, and after a timeout.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.sensing.deadline()
    }

    /// Turns every voice off when the input has been silent too long at `now`,
    /// as General MIDI 2 section 5.1 asks: each voice is released and the pedals
    /// come up. Nothing before the [`deadline`](Self::deadline).
    pub fn on_timeout(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.on_timeout(now);
        self.turn_voices_off(timed_out)
    }

    fn turn_voices_off(&mut self, timed_out: bool) -> &[VoiceCommand] {
        self.begin();
        if timed_out {
            let events = self.receiver.turn_voices_off();
            self.received.extend_from_slice(events);
            self.carry_out();
            self.finish();
        }
        &self.out
    }

    /// Empties what the last call left.
    fn begin(&mut self) {
        self.out.clear();
        self.received.clear();
        self.retired.clear();
    }

    /// Delivers the notes' values once their voices are placed, and ends the
    /// notes no voice has.
    fn finish(&mut self) {
        self.deliver();
        self.end_silent_notes();
    }

    fn manager_of(&self, channel: MidiChannel) -> Option<MidiChannel> {
        self.layout()?.manager_of(channel)
    }

    /// Each channel's Manager Channel, by channel number.
    fn managers(&self) -> [Option<MidiChannel>; CHANNELS] {
        let mut managers = [None; CHANNELS];
        for channel in MidiChannel::all() {
            managers[channel.index()] = self.manager_of(channel);
        }
        managers
    }

    /// Tells the pitch of each channel whose zone is not what it was.
    fn retune_moved(&mut self, before: [Option<MidiChannel>; CHANNELS]) {
        let after = self.managers();
        for channel in MidiChannel::all() {
            if before[channel.index()] != after[channel.index()] {
                self.retune(channel);
            }
        }
    }

    /// Whether `channel` is a Melody or a Rhythm Channel now.
    #[must_use]
    pub fn role(&self, channel: MidiChannel) -> Role {
        self.receiver.general_midi().role(channel)
    }

    /// The bank and program `channel` plays (General MIDI 2 sections 3.2 and 3.3.1): program 0
    /// of the channel's role's bank until a Program Change, which a Bank Select (CC 0, CC 32)
    /// reaches with it. A Program Change releases no sounding note.
    #[must_use]
    pub fn program(&self, channel: MidiChannel) -> Program {
        self.receiver.general_midi().program(channel)
    }

    /// The Reverb's type and time, as Global Parameter Control set them (General MIDI 2
    /// section 4.4). The instrument applies them to its own effect.
    #[must_use]
    pub fn reverb(&self) -> reverb::Parameters {
        self.receiver.general_midi().reverb()
    }

    /// The Chorus's parameters, as Global Parameter Control set them (General MIDI 2 section
    /// 4.5). The instrument applies them to its own effect.
    #[must_use]
    pub fn chorus(&self) -> chorus::Parameters {
        self.receiver.general_midi().chorus()
    }

    /// What Controller Destination Setting routes the Channel Pressure and one Control Change of
    /// `channel` to, with where that controller is (General MIDI 2 section 4.6): nothing on a
    /// Rhythm Channel that ignores it. The pitch it adds is already in
    /// [`channel_pitch`](Self::channel_pitch); the filter, amplitude and LFO ranges are the
    /// instrument's to apply.
    #[must_use]
    pub fn controller_destinations(&self, channel: MidiChannel) -> Routing {
        self.receiver
            .general_midi()
            .controller_destinations(channel)
    }

    /// What Key-Based Instrument Control set of `key` of `channel` (General MIDI 2 section
    /// 4.8): [`Controls::PRESET`] where nothing was set, and on a Melody Channel that ignores it.
    #[must_use]
    pub fn key_controls(&self, channel: MidiChannel, key: NoteNumber) -> Controls {
        self.receiver.general_midi().key_controls(channel, key)
    }

    /// The Pan of `key` of the Rhythm Channel `channel`: what a Key-Based Instrument Control
    /// gave it, else its Drum Set's preset. `None` on a Melody Channel, and for a key that
    /// sounds nothing and was given none (General MIDI 2 sections 3.3.5 and 4.8).
    #[must_use]
    pub fn key_pan(&self, channel: MidiChannel, key: NoteNumber) -> Option<U7> {
        self.receiver.general_midi().key_pan(channel, key)
    }

    /// Whether `channel` is a Rhythm Channel that does not respond to `message`
    /// ([`VoiceConfig::recommended_ignores`]). [`receive`](Self::receive) drops these
    /// itself; an instrument that applies a message the core keeps nothing of,
    /// the Soft pedal or a Sound Controller (CC 67, 71 to 78), asks here first.
    #[must_use]
    pub fn ignores(&self, channel: MidiChannel, message: &ChannelVoice) -> bool {
        self.receiver.general_midi().ignores(channel, message)
    }

    /// Every channel's [`ControllerState`], by channel number.
    #[must_use]
    pub fn channels(&self) -> [ControllerState; CHANNELS] {
        let mut channels = [*self.channel(MidiChannel::MIN); CHANNELS];
        for channel in MidiChannel::all() {
            channels[channel.index()] = *self.channel(channel);
        }
        channels
    }

    /// What `channel` has been told apart from its notes: its controllers,
    /// pressure, pitch wheel and tuning. The
    /// instrument reads the ones it renders (modulation, volume, pan,
    /// expression) from it when it makes a block.
    #[must_use]
    pub fn channel(&self, channel: MidiChannel) -> &ControllerState {
        self.channel_voice().channel(channel)
    }

    /// What holds `id` open, if it is a voice the core knows and has not
    /// released (nothing keeps a released note open; its [`phase`](Self::phase)
    /// says so).
    #[must_use]
    pub fn holds(&self, id: VoiceId) -> Option<Holds> {
        self.note(id)
            .filter(|n| !n.released)
            .map(|n| self.gate(n.note))
    }

    /// What holds `id` open or whether it is released, if the core knows it.
    #[must_use]
    pub fn phase(&self, id: VoiceId) -> Option<Phase> {
        self.note(id).map(|n| {
            if n.released {
                Phase::Releasing
            } else if self.gate(n.note).is_key_down() {
                Phase::Key
            } else {
                Phase::Pedal
            }
        })
    }

    /// The tuning, the Master settings, and under them the channels and notes.
    fn universal(&self) -> &universal_receiver::Receiver<NoteId> {
        self.receiver.general_midi().universal_receiver()
    }

    /// Each channel's controllers, and every note's and channel's pitch.
    fn channel_voice(&self) -> &ump_receiver::Receiver<NoteId> {
        self.universal().channel_voice_receiver()
    }

    /// The keys, pedals and modes, and which notes sound.
    fn channel_notes(&self) -> &channel_notes::Receiver<NoteId, NoteData> {
        self.channel_voice().channel_notes()
    }

    /// What keeps the receiver's note `id`, which sounds and is not released.
    fn gate(&self, id: NoteId) -> Holds {
        self.channel_notes().holds(id).unwrap_or(Holds::struck())
    }

    fn note(&self, id: VoiceId) -> Option<&Note> {
        self.notes
            .binary_search_by_key(&id, |n| n.id)
            .ok()
            .map(|i| &self.notes[i])
    }

    fn push(&mut self, c: VoiceCommand) {
        debug_assert!(self.out.len() < self.out.capacity(), "command buffer full");
        if self.out.len() < self.out.capacity() {
            self.out.push(c);
        }
    }

    /// Reads one message on `channel`, with `level` to ask about the voices
    /// that exist (the envelope level of a voice, `None` when it has ended), and
    /// returns what to do. The slice is valid until the next call.
    ///
    /// # Registered parameters
    ///
    /// A Registered Controller sets the channel's pitch bend sensitivity (RPN
    /// 0), Channel Fine and Coarse Tuning (1 and 2), Tuning Program and Bank
    /// Select (3 and 4) and Modulation Depth Range (5). A Relative Registered
    /// Controller (M2-104 section 7.4.8) adds its two's complement delta to the
    /// value the channel holds for one of those and then takes the same path as
    /// an absolute one. The sum saturates at the ends of the 32-bit word, which
    /// the specification leaves open, so a nudge up from the top stays at the
    /// top. Any other parameter and every Relative Assignable Controller have no
    /// value here to add to and are ignored, and Data Increment and Decrement
    /// (CC 96 and 97) are not read: a MIDI 1.0 input's are
    /// [`translate`](Self::translate)'s.
    pub fn receive<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        level: impl Fn(VoiceId) -> Option<Amplitude>,
    ) -> &[VoiceCommand] {
        let levels: Levels<'_> = &level;
        self.begin();
        match message {
            // A MIDI 2.0 Note On at velocity 0 is a Note On (M2-104 section
            // 7.4.2), played as quietly as there is. A MIDI 1.0 one is a Note
            // Off, and `translate` makes it one.
            ChannelVoice::NoteOn {
                note,
                velocity,
                attribute,
            } => {
                let message = ChannelVoice::NoteOn {
                    note,
                    velocity: velocity.max(Velocity::new(1)),
                    attribute,
                };
                self.note_on(channel, message, patch, levels);
            }
            ChannelVoice::NoteOff { .. } => {
                self.note_off(channel, message, patch, levels);
            }
            // The channel's controllers, pressure, wheel, registered parameters,
            // program and zones, and the per-note state: the receiver's, and this
            // core carries what it says to the voices.
            _ => self.pass(channel, message),
        }
        self.finish();
        &self.out
    }

    /// Gives the receiver `message`, keeping what it says in `received`.
    fn feed_receiver(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        id: NoteId,
        choose: impl FnOnce(channel_notes::KeysDown<'_, NoteId, NoteData>) -> Option<NoteId>,
    ) {
        let received = self.receiver.receive(channel, message, id, choose);
        self.scope = received.scope;
        self.received.clear();
        self.received.extend_from_slice(received.events);
    }

    /// Gives the receiver a `message` that strikes and ends no key, and carries
    /// out what it says of the notes, the channel's pitch and the zones.
    fn pass(&mut self, channel: MidiChannel, message: ChannelVoice) {
        let before = self.managers();
        self.feed_receiver(channel, message, NoteId::default(), |_| None);
        self.carry_out();
        self.retune_moved(before);
    }

    /// Carries out what the receiver said, but for the per-note values, which
    /// are delivered once the message's voices are placed
    /// ([`deliver`](Self::deliver)).
    fn carry_out(&mut self) {
        for i in 0..self.received.len() {
            match self.received[i] {
                Event::GeneralMidi(Plain::Universal(Heard::ChannelVoice(event))) => match event {
                    ump_receiver::Event::Note(event) => self.gate_event(event),
                    ump_receiver::Event::ChannelPitch { channel, .. } => self.retune(channel),
                    ump_receiver::Event::PerNote(_) => {}
                },
                Event::GeneralMidi(Plain::Universal(Heard::Retune { id, tuning })) => {
                    self.tune_voices(id, tuning);
                }
                Event::GeneralMidi(Plain::Role { channel, role }) => {
                    self.push(VoiceCommand::Role { channel, role });
                }
                Event::GeneralMidi(Plain::Reset(_)) => self.mute_all(),
                // A zone note's values, delivered with the per-note ones.
                Event::Expression(_) => {}
            }
        }
    }

    /// A General MIDI System message reset the receiver: every voice goes, and
    /// every channel's pitch is to be read again.
    fn mute_all(&mut self) {
        for i in 0..self.notes.len() {
            let id = self.notes[i].id;
            self.push(VoiceCommand::Cut(id));
        }
        self.notes.clear();
        for channel in MidiChannel::all() {
            self.retune(channel);
        }
    }

    /// Tells every voice of the note `note` that its key now sounds `tune` from
    /// equal temperament.
    fn tune_voices(&mut self, note: NoteId, tune: Semitones) {
        for i in 0..self.notes.len() {
            if self.notes[i].note == note {
                let id = self.notes[i].id;
                self.push(VoiceCommand::Tune { id, tune });
            }
        }
    }

    /// How far the key of the note `note`, which sounds, is from equal
    /// temperament.
    fn note_tune(&self, note: NoteId) -> Semitones {
        self.universal()
            .note_tuning(note)
            .unwrap_or(Semitones::new(0.0))
    }

    /// Reads one Universal System Exclusive message the instrument heard
    /// ([`Reader`](tutti_universal_sysex::universal::Reader) says who it was
    /// for), and returns what to do and what to send back. The commands are
    /// valid until the next call.
    ///
    /// - **Master Volume and Balance** (M1 p.57) change the
    ///   [`master`](Self::master) levels, which the instrument applies to its output; no
    ///   command.
    /// - **Master Fine and Coarse Tuning** (CA-025) move every channel's pitch:
    ///   a [`VoiceCommand::Retune`] for each channel but the Rhythm Channels.
    /// - **General MIDI System On, Level 2 System On and System Off** (M1 p.52,
    ///   GM2 section 4.9): all
    ///   currently sounding notes mute ([`VoiceCommand::Cut`] for each voice, the releasing
    ///   ones too),
    ///   and the device returns to its initial status: each channel's
    ///   controllers back to their defaults ([`INITIAL_VALUES`], which is
    ///   RP-015's reset and more: volume 100, pan centre, no registered
    ///   parameter kept), the pedals up, the keys that are down forgotten, and the master
    ///   tuning, volume and balance sent to all devices back to their defaults (those sent to
    ///   this device's own ID are its knob's and stay). On
    ///   is General MIDI's initial status: every channel polyphonic (GM2 section
    ///   2.5), a wheel that spans 2 semitones (RP-003) and Channel 10 the Rhythm
    ///   Channel. Off is the instrument's
    ///   own mode, the
    ///   [`VoiceConfig::mode`], [`VoiceConfig::bend_range`] and
    ///   [`VoiceConfig::rhythm_channels`] it was built with. A [`VoiceCommand::Retune`] follows
    ///   for every channel.
    /// - **The MIDI Tuning Standard** (`08`; tables: [`Capacity`]): a Single Note
    ///   Tuning Change and a dump store into the tuning program they name (bank 0 when
    ///   the message has no bank byte); a real-time change (and Scale/Octave Tuning, per
    ///   channel mask) answers a [`VoiceCommand::Tune`] for each sounding note whose key now
    ///   sounds elsewhere, a non-real-time one and a dump tell no voice. A program or bank
    ///   the core has no room for is ignored and counted ([`losses`](Self::losses)).
    ///   A Bulk Tuning Dump Request for this device ([`VoiceConfig::device`]) or all devices
    ///   is answered by [`Response::reply`], the dump for the instrument to send.
    /// - **The effects, Controller Destination Setting and Key-Based Instrument
    ///   Control** are kept; a destination that moves a channel's pitch sends its
    ///   [`VoiceCommand::Retune`].
    /// - Identity Request and Reply are the device inquiry's (M1 p.40), a message
    ///   on a wire the instrument does not own: no command.
    pub fn apply_universal(&mut self, heard: Addressed) -> Response<'_> {
        self.begin();
        let response = self.receiver.receive_universal(heard);
        let reply = response.reply;
        self.received.extend_from_slice(response.events);
        self.carry_out();
        self.deliver();
        Response {
            commands: &self.out,
            reply,
        }
    }

    /// Stores `table` as tuning program `program` of `bank`, replacing what it
    /// stored, without changing a sounding note (the instrument's initial tunings,
    /// or a host's; the messages that store one are
    /// [`apply_universal`](Self::apply_universal)'s).
    ///
    /// # Errors
    ///
    /// [`NoSuchTuning`] when the core has no such bank or program
    /// ([`VoiceConfig::tuning`]); it is not counted, the caller has it.
    pub fn store_tuning(
        &mut self,
        bank: U7,
        program: U7,
        table: KeyTable,
    ) -> Result<(), NoSuchTuning> {
        self.receiver.set_table(bank, program, table)
    }

    /// The table of tuning program `program` of `bank`, if the core has it.
    #[must_use]
    pub fn tuning(&self, bank: U7, program: U7) -> Option<&KeyTable> {
        self.universal().tuning().table(bank, program)
    }

    /// What the core could not keep, cumulative: the tuning messages
    /// [refused](Losses::refused) for a bank or program it has no room for,
    /// which changed nothing (a dump, a Single Note Tuning Change, or a Tuning
    /// Bank or Program Select; MTS: such a message is ignored), and the per-note
    /// values and notes [evicted](Losses::evicted) from a full table
    /// ([`Receiver::losses`](tutti_general_midi::mpe::Receiver::losses)).
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.receiver.losses()
    }

    /// The Master Volume, Balance and Tuning the Universal messages set, for
    /// this device and for all of them (M1 p.57, CA-025). The tuning already
    /// moves the voices. The volume and the balance are the instrument's to
    /// apply to its output: the volume by General MIDI 2's law
    /// ([`tutti_general_midi::master::gain`]), the balance by a curve of its
    /// own, since no specification gives one.
    #[must_use]
    pub fn master(&self) -> &Master {
        self.universal().master()
    }

    /// The glide a note on `key` makes from `from`, the receiver's source note.
    fn glide(
        &self,
        channel: MidiChannel,
        from: Option<NoteNumber>,
        key: NoteNumber,
    ) -> Option<Glide> {
        let from = from?;
        let steps = self.channel(channel).portamento_time_steps();
        let time = portamento_time::glide_time_between(from, key, steps);
        let from_tune = self.universal().key_tuning(channel, from);
        Some(Glide {
            from,
            from_tune,
            time,
        })
    }

    /// Turns what the per-note state and the zones said of notes' values into
    /// commands for the voices of each note named.
    fn deliver(&mut self) {
        for e in 0..self.received.len() {
            let (Event::GeneralMidi(Plain::Universal(Heard::ChannelVoice(
                ump_receiver::Event::PerNote(event),
            )))
            | Event::Expression(event)) = self.received[e]
            else {
                continue;
            };
            let (note, control) = match event {
                NoteEvent::Control { id, control, .. } => (id, Some(control)),
                NoteEvent::Reset { id } => (id, None),
                _ => continue,
            };
            for i in 0..self.notes.len() {
                if self.notes[i].note == note {
                    let id = self.notes[i].id;
                    self.push(match control {
                        Some(control) => VoiceCommand::Control { id, control },
                        None => VoiceCommand::ResetControls(id),
                    });
                }
            }
        }
    }

    /// The voices `patch` makes of a strike.
    fn specs<P: Patch + ?Sized>(
        &self,
        patch: &P,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: Velocity,
    ) -> ([VoiceSpec; MAX_SPECS], usize) {
        let mut specs = [VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        }; MAX_SPECS];
        let mut count = 0;
        let strike = Strike {
            channel,
            key,
            velocity,
            program: self.program(channel),
            role: self.role(channel),
        };
        patch.voices(strike, &mut |s| {
            if count < MAX_SPECS {
                specs[count] = s;
                count += 1;
            }
        });
        (specs, count)
    }

    fn note_on<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        levels: Levels<'_>,
    ) {
        let id = self.minted;
        self.minted = id.next_minted();
        self.strike += 1;
        self.strike_note = id;
        self.reconcile(levels);
        // The receiver glides from it and uses it up; a Mono channel also needs
        // it, to know which releasing voice it moves.
        let source = self.channel_notes().portamento_source(channel);
        self.feed_receiver(channel, message, id, |_| None);
        let mono = self.channel_notes().is_mono(channel);
        for i in 0..self.received.len() {
            let Event::GeneralMidi(Plain::Universal(Heard::ChannelVoice(
                ump_receiver::Event::Note(event),
            ))) = self.received[i]
            else {
                continue;
            };
            match event {
                channel_notes::Event::Start(struck) if mono => {
                    let takeover = Takeover {
                        moving_from: None,
                        source,
                    };
                    self.play_mono(struck, takeover, patch, levels);
                }
                channel_notes::Event::Retrigger { to, .. } if mono => {
                    let takeover = Takeover {
                        moving_from: None,
                        source,
                    };
                    self.play_mono(to, takeover, patch, levels);
                }
                channel_notes::Event::Retarget { from, to } if mono => {
                    let takeover = Takeover {
                        moving_from: Some(from),
                        source,
                    };
                    self.play_mono(to, takeover, patch, levels);
                }
                channel_notes::Event::Start(struck)
                | channel_notes::Event::Retrigger { to: struck, .. } => {
                    self.play_poly(struck, patch, levels);
                }
                // A Portamento Control names a key that sounds: its voices
                // glide to the new one without re-attacking, and no new voice
                // is assigned (M1 p.16).
                channel_notes::Event::Retarget { from, to } => self.glide_voices(from, to),
                event => self.gate_event(event),
            }
        }
        if !self.notes.iter().any(|n| n.note == id) {
            self.end_sound(channel, id);
        }
    }

    /// The voices of a strike on a polyphonic channel.
    fn play_poly<P: Patch + ?Sized>(&mut self, struck: Struck, patch: &P, levels: Levels<'_>) {
        let Struck {
            channel,
            key,
            velocity: NoteData { velocity, .. },
            glide_from,
            ..
        } = struck;
        if self.rules.retrigger == Retrigger::Replace {
            self.replace(channel, key);
        }
        let (specs, count) = self.specs(patch, channel, key, velocity);
        for &spec in &specs[..count] {
            self.start_poly(channel, key, velocity, spec, levels, glide_from);
        }
    }

    /// Releases every earlier strike of `key` on `channel`: its voices, and the
    /// receiver's note, so the next Note Off is for the new one.
    fn replace(&mut self, channel: MidiChannel, key: NoteNumber) {
        let new = self.strike_note;
        for i in 0..self.notes.len() {
            let n = &mut self.notes[i];
            if n.channel == channel && n.key == key && !n.released {
                n.released = true;
                n.recapturable = false;
                let (id, note) = (n.id, n.note);
                self.receiver.release(note);
                self.push(VoiceCommand::Release {
                    id,
                    velocity: Velocity::CENTER,
                });
            }
        }
        // A key that is down with no voice goes too.
        loop {
            let earlier = self
                .channel_notes()
                .keys_down(channel)
                .find(|down| down.key == key && down.id != new);
            let Some(earlier) = earlier else {
                break;
            };
            self.receiver.release(earlier.id);
        }
    }

    /// Moves the voices of the receiver's note `from` to `to`, gliding, with no
    /// new attack: the open ones, else the releasing ones (M1 p.16: a currently
    /// sounding voice). A damped voice is being ended and is not moved.
    fn glide_voices(&mut self, from: NoteId, to: Struck) {
        let of_source = |n: &Note| n.note == from && !n.damped;
        let open = self.notes.iter().any(|n| of_source(n) && !n.released);
        for i in 0..self.notes.len() {
            let n = self.notes[i];
            if of_source(&n) && !(open && n.released) {
                self.move_voice(i, to);
            }
        }
    }

    /// Moves the voice at `i` to the note `to` without a new attack.
    fn move_voice(&mut self, i: usize, to: Struck) {
        let glide = self.glide(to.channel, to.glide_from, to.key);
        let tune = self.note_tune(to.id);
        let n = &mut self.notes[i];
        let old = Retired::from_note(n);
        n.released = false;
        n.recapturable = true;
        n.key = to.key;
        n.strike = self.strike;
        n.note = self.strike_note;
        let id = n.id;
        self.retire(old);
        self.push(VoiceCommand::Retarget {
            id,
            key: to.key,
            tune,
            velocity: to.velocity.velocity,
            glide,
        });
    }

    /// Liveness is read on a note message only: a voice the instrument no
    /// longer has (it ended, as a sampler's does at its sample's end) leaves
    /// the table, so the polyphony, the steal and a return to a key that is down see
    /// what sounds.
    fn reconcile(&mut self, levels: Levels<'_>) {
        let retired = &mut self.retired;
        self.notes.retain(|n| {
            let alive = levels(n.id).is_some();
            let gone = Retired::from_note(n);
            if !alive && retired.len() < retired.capacity() && !retired.contains(&gone) {
                retired.push(gone);
            }
            alive
        });
        self.end_silent_notes();
    }

    /// A voice left the table: its note is ended once no voice has it
    /// ([`end_silent_notes`](Self::end_silent_notes)).
    fn retire(&mut self, note: Retired) {
        if self.retired.len() < self.retired.capacity() && !self.retired.contains(&note) {
            self.retired.push(note);
        }
    }

    /// Ends in the receiver every note whose voices have all left the table, so
    /// its number stops moving it.
    fn end_silent_notes(&mut self) {
        for i in 0..self.retired.len() {
            let gone = self.retired[i];
            if !self.notes.iter().any(|n| n.note == gone.note) {
                self.end_sound(gone.channel, gone.note);
            }
        }
    }

    /// The receiver's note `id` on `channel` has no voice left to sound it. On a
    /// Mono channel its key stays down, to be returned to. Elsewhere the note is
    /// released too: a Note Off of its key is then for a strike that still
    /// sounds, and a Rhythm Channel's note, which may take none, is not kept for
    /// good.
    fn end_sound(&mut self, channel: MidiChannel, id: NoteId) {
        if !self.channel_notes().is_mono(channel) {
            self.receiver.release(id);
        }
        self.receiver.end(id);
    }

    /// A voice of an exclusive class ends the sounding voices of that class in
    /// its scope (SF2 2.04 section 8.1.2, generator 57), on any channel, never
    /// one of its own strike. The spec says rapidly terminated, not cut: the
    /// voices are told to [`VoiceCommand::Damp`], once, and count as released from
    /// then on. `except` is a (channel, tag) taken over in place instead
    /// (mono), which is not damped.
    fn damp_exclusive(&mut self, spec: VoiceSpec, except: Option<(MidiChannel, u32)>) {
        if !self.rules.exclusive_groups || spec.group.is_none() {
            return;
        }
        let strike = self.strike;
        for i in 0..self.notes.len() {
            let n = &mut self.notes[i];
            if n.group == spec.group
                && n.scope == spec.scope
                && n.strike != strike
                && !n.damped
                && except != Some((n.channel, n.tag))
            {
                n.damped = true;
                n.released = true;
                n.recapturable = false;
                let (id, channel, note) = (n.id, n.channel, n.note);
                self.push(VoiceCommand::Damp(id));
                self.fade_damped(channel, note);
            }
        }
    }

    /// A note whose voices are all damped fades: no pedal keeps it and no
    /// Portamento Control names it, and it follows its number's per-note values
    /// until the instrument no longer has a voice of it (M2-104 section 7.4.5,
    /// p. 51). On a Mono channel its key stays down, to be returned to.
    fn fade_damped(&mut self, channel: MidiChannel, id: NoteId) {
        if id != self.strike_note && !self.notes.iter().any(|n| n.note == id && !n.damped) {
            if !self.channel_notes().is_mono(channel) {
                self.receiver.release(id);
            }
            self.receiver.fade(id);
        }
    }

    fn start_poly(
        &mut self,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: Velocity,
        spec: VoiceSpec,
        levels: Levels<'_>,
        from: Option<NoteNumber>,
    ) {
        self.damp_exclusive(spec, None);
        let steal = if self.notes.len() < self.rules.polyphony.get() {
            None
        } else if let Some(v) = self.victim(levels) {
            Some(v)
        } else {
            return;
        };
        self.start(channel, key, velocity, spec, steal, from);
    }

    /// Mono and legato: the channel has one note, and a new key takes over the
    /// voices of the note it had, layer by layer (equal tags), sounding or
    /// released (a released tail is cut, as on a monosynth).
    fn play_mono<P: Patch + ?Sized>(
        &mut self,
        struck: Struck,
        takeover: Takeover,
        patch: &P,
        levels: Levels<'_>,
    ) {
        let Struck {
            channel,
            key,
            velocity: NoteData { velocity, .. },
            glide_from,
            ..
        } = struck;
        let Takeover {
            moving_from,
            source,
        } = takeover;
        let (specs, count) = self.specs(patch, channel, key, velocity);
        let strike = self.strike;
        for &spec in &specs[..count] {
            self.damp_exclusive(spec, Some((channel, spec.tag)));
            // The prior voice of this layer: of the note the sound moves from,
            // then a sounding one before a tail.
            let prior = self
                .notes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.channel == channel && n.tag == spec.tag && n.strike != strike)
                .min_by_key(|(_, n)| (moving_from != Some(n.note), n.released))
                .map(|(i, _)| i);
            match prior {
                // Legato moves a voice still open; a Portamento Control moves one
                // that sounds its source key, releasing or not (M1 p.16).
                Some(i)
                    if moving_from.is_some_and(|from| {
                        let n = &self.notes[i];
                        !n.damped && (n.note == from && !n.released || source == Some(n.key))
                    }) =>
                {
                    self.move_voice(i, struck);
                }
                Some(i) => {
                    let id = self.notes[i].id;
                    self.start(channel, key, velocity, spec, Some(id), glide_from);
                }
                None => self.start_poly(channel, key, velocity, spec, levels, glide_from),
            }
        }
        // Layers the new key lacks go.
        for i in 0..self.notes.len() {
            let n = &mut self.notes[i];
            if n.channel == channel && n.strike != strike && !n.released {
                n.released = true;
                n.recapturable = false;
                let id = n.id;
                self.push(VoiceCommand::Release {
                    id,
                    velocity: Velocity::CENTER,
                });
            }
        }
    }

    fn start(
        &mut self,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: Velocity,
        spec: VoiceSpec,
        steal: Option<VoiceId>,
        from: Option<NoteNumber>,
    ) {
        let glide = self.glide(channel, from, key);
        let tune = self.note_tune(self.strike_note);
        if let Some(v) = steal
            && let Ok(i) = self.notes.binary_search_by_key(&v, |n| n.id)
        {
            let gone = Retired::from_note(&self.notes.remove(i));
            self.retire(gone);
        }
        let id = VoiceId(self.next);
        self.next += 1;
        self.notes.push(Note {
            id,
            note: self.strike_note,
            strike: self.strike,
            channel,
            key,
            group: spec.group,
            scope: spec.scope,
            tag: spec.tag,
            released: false,
            damped: false,
            recapturable: true,
        });
        self.push(VoiceCommand::Start {
            id,
            channel,
            key,
            tune,
            velocity,
            spec,
            steal,
            glide,
        });
    }

    /// Who gives way, in one pass over the notes (which are in id order, so the
    /// first of equals is the oldest): released voices first, the quietest of
    /// them; then by [`Order`]. A strike's own voices are not candidates.
    fn victim(&self, levels: Levels<'_>) -> Option<VoiceId> {
        let Steal::By(order) = self.rules.steal else {
            return None;
        };
        let mut best: Option<(&Note, f64)> = None;
        for n in &self.notes {
            let level = levels(n.id).map_or(0.0, Amplitude::get);
            if n.strike == self.strike {
                continue;
            }
            let better = best.is_none_or(|(b, bl)| match (n.released, b.released) {
                (true, false) => true,
                (false, true) => false,
                (true, true) => level.total_cmp(&bl).is_lt(),
                (false, false) => match order {
                    Order::Oldest => false,
                    Order::Newest => true,
                    Order::Quietest => level.total_cmp(&bl).is_lt(),
                    Order::HighestNote => n.key > b.key,
                    Order::LowestNote => n.key < b.key,
                },
            });
            if better {
                best = Some((n, level));
            }
        }
        best.map(|(n, _)| n.id)
    }

    fn note_off<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        levels: Levels<'_>,
    ) {
        self.reconcile(levels);
        // The last-note priority: the most recent key that is down returns. A
        // Note Off strikes nothing, so the id is not used.
        self.feed_receiver(channel, message, NoteId::default(), |mut keys| {
            keys.next_back().map(|down| down.id)
        });
        for i in 0..self.received.len() {
            let Event::GeneralMidi(Plain::Universal(Heard::ChannelVoice(
                ump_receiver::Event::Note(event),
            ))) = self.received[i]
            else {
                continue;
            };
            match event {
                channel_notes::Event::Start(back) => self.return_to(back, None, patch, levels),
                channel_notes::Event::Retrigger { to, .. } => {
                    self.return_to(to, None, patch, levels);
                }
                channel_notes::Event::Retarget { from, to } => {
                    self.return_to(to, Some(from), patch, levels);
                }
                event => self.gate_event(event),
            }
        }
    }

    /// The sound of a Mono channel goes back to the key `back`, which is down.
    fn return_to<P: Patch + ?Sized>(
        &mut self,
        back: Struck,
        moving_from: Option<NoteId>,
        patch: &P,
        levels: Levels<'_>,
    ) {
        self.strike += 1;
        self.strike_note = back.id;
        let takeover = Takeover {
            moving_from,
            source: None,
        };
        self.play_mono(back, takeover, patch, levels);
        if !self.notes.iter().any(|n| n.note == back.id) {
            self.end_sound(back.channel, back.id);
        }
    }

    /// Carries out what the receiver says of a note that already sounds.
    fn gate_event(&mut self, event: channel_notes::Event<NoteId, NoteData>) {
        match event {
            channel_notes::Event::Release { id, velocity } => {
                let velocity = velocity.map_or(Velocity::CENTER, |data| data.velocity);
                for i in 0..self.notes.len() {
                    let n = &mut self.notes[i];
                    if n.note == id && !n.released {
                        n.released = true;
                        let id = n.id;
                        self.push(VoiceCommand::Release { id, velocity });
                    }
                }
            }
            channel_notes::Event::Stop(id) => self.cut_where(|n| n.note == id),
            channel_notes::Event::Recapture(id) => {
                for i in 0..self.notes.len() {
                    let n = &mut self.notes[i];
                    if n.note == id && n.released && n.recapturable {
                        n.released = false;
                        let id = n.id;
                        self.push(VoiceCommand::Recapture(id));
                    }
                }
            }
            // A note that is given a sound is the note message's to place.
            channel_notes::Event::Start(_)
            | channel_notes::Event::Retarget { .. }
            | channel_notes::Event::Retrigger { .. } => {}
        }
    }

    /// Cuts every voice `which` picks.
    fn cut_where(&mut self, which: impl Fn(&Note) -> bool) {
        let mut i = 0;
        while i < self.notes.len() {
            if which(&self.notes[i]) {
                let id = self.notes[i].id;
                self.push(VoiceCommand::Cut(id));
                let gone = Retired::from_note(&self.notes.remove(i));
                self.retire(gone);
            } else {
                i += 1;
            }
        }
    }

    /// Tells the instrument where `channel`'s pitch ended up.
    fn retune(&mut self, channel: MidiChannel) {
        let bend = self.channel_pitch(channel);
        self.push(VoiceCommand::Retune { channel, bend });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tutti_general_midi::channel::PERCUSSION_BANK;
    use tutti_general_midi::modulation_depth_range::modulation_depth;
    use tutti_general_midi::percussion::ORCHESTRA_SET;
    use tutti_midi1::U7;
    use tutti_midi1::control_change::ControllerNumber;
    use tutti_midi1::parameter_number::Rpn;
    use tutti_ump::midi2::{
        Attribute, Bank, BendValue, ControlValue, Pitch, RegisteredPerNoteController,
    };
    use tutti_ump::reserved::MaybeReserved;
    use tutti_universal_sysex::universal::Received;
    use tutti_universal_sysex::{Recipient, Universal, gm, universal};

    /// SplitMix64 from a fixed seed, for the random message tests.
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    /// One voice per note, no group.
    struct One;
    impl Patch for One {
        fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag: 0,
            });
        }
    }

    /// Two layers per note, both in `group` of `scope` (a stereo pair when the
    /// group is not 0).
    struct Pair {
        group: u16,
        scope: u32,
    }
    impl Patch for Pair {
        fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            for tag in 0..2 {
                spec(VoiceSpec {
                    group: NonZeroU16::new(self.group),
                    scope: self.scope,
                    tag,
                });
            }
        }
    }

    /// One voice in `group` of `scope`.
    struct Grouped {
        scope: u32,
    }
    impl Patch for Grouped {
        fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            spec(VoiceSpec {
                group: NonZeroU16::new(7),
                scope: self.scope,
                tag: 0,
            });
        }
    }

    const POLY: VoiceConfig = VoiceConfig::poly(NonZeroUsize::new(4).unwrap());
    const MONO: VoiceConfig = VoiceConfig::mono();
    const LEGATO: VoiceConfig = VoiceConfig::legato();

    /// The instrument's side: the voices it has, in id order, carrying out the
    /// commands.
    struct Sim {
        core: VoiceAllocator,
        voices: Vec<Sounding>,
    }

    /// A voice the instrument has, and its envelope level.
    struct Sounding {
        id: VoiceId,
        level: Amplitude,
    }
    fn voice_id(n: u64) -> VoiceId {
        VoiceId::new(n)
    }
    fn release(n: u64) -> VoiceCommand {
        VoiceCommand::Release {
            id: voice_id(n),
            velocity: Velocity::CENTER,
        }
    }

    impl Sim {
        fn new(rules: VoiceConfig) -> Self {
            Self {
                core: VoiceAllocator::new(rules),
                voices: vec![],
            }
        }
        fn send<P: Patch>(
            &mut self,
            channel: u8,
            message: ChannelVoice,
            patch: &P,
        ) -> Vec<VoiceCommand> {
            let voices = &self.voices;
            let commands = self
                .core
                .receive(MidiChannel::new(channel).unwrap(), message, patch, |id| {
                    voices.iter().find(|v| v.id == id).map(|v| v.level)
                })
                .to_vec();
            for command in &commands {
                match *command {
                    VoiceCommand::Start { id, steal, .. } => {
                        self.voices.retain(|v| Some(v.id) != steal);
                        self.voices.push(Sounding {
                            id,
                            level: Amplitude::new(1.0).unwrap(),
                        });
                    }
                    VoiceCommand::Cut(id) => self.voices.retain(|v| v.id != id),
                    _ => {}
                }
            }
            commands
        }
        fn note_on(&mut self, channel: u8, key: u8) -> Vec<VoiceCommand> {
            self.note_on_with(channel, key, &One)
        }
        fn note_on_with<P: Patch>(&mut self, channel: u8, key: u8, patch: &P) -> Vec<VoiceCommand> {
            self.send(
                channel,
                ChannelVoice::NoteOn {
                    note: NoteNumber::new(key).unwrap(),
                    velocity: Velocity::CENTER,
                    attribute: Attribute::NoAttributeData,
                },
                patch,
            )
        }
        fn note_off(&mut self, channel: u8, key: u8) -> Vec<VoiceCommand> {
            self.note_off_with(channel, key, &One)
        }
        fn note_off_with<P: Patch>(
            &mut self,
            channel: u8,
            key: u8,
            patch: &P,
        ) -> Vec<VoiceCommand> {
            self.send(
                channel,
                ChannelVoice::NoteOff {
                    note: NoteNumber::new(key).unwrap(),
                    velocity: Velocity::CENTER,
                    attribute: Attribute::NoAttributeData,
                },
                patch,
            )
        }
        fn control_change(&mut self, channel: u8, number: u8, value: u8) -> Vec<VoiceCommand> {
            self.send(
                channel,
                ChannelVoice::ControlChange {
                    controller: ControllerNumber::new(number).unwrap(),
                    value: ControlValue::new(u32::from(value) << 25),
                },
                &One,
            )
        }
        fn end(&mut self, id: VoiceId) {
            self.voices.retain(|v| v.id != id);
        }
    }

    // ---- allocation ---------------------------------------------------

    /// `poly`, `mono` and `legato` differ in the mode alone, `Default` is the
    /// polyphonic one, and a setter changes only its own field. The bend
    /// defaults are General MIDI's (RP-003's 2 semitones) and M2-104 7.4.13's
    /// per-note range has none, and takes M1-100's 48.
    #[test]
    fn the_rules_constructors_differ_in_mode_and_the_setters_in_one_field() {
        assert_eq!(
            VoiceConfig::poly(NonZeroUsize::new(8).unwrap()),
            VoiceConfig::default()
        );
        assert_eq!(
            VoiceConfig::mono(),
            VoiceConfig::poly(VoiceConfig::DEFAULT_POLYPHONY).with_mode(Mode::Mono)
        );
        assert_eq!(VoiceConfig::legato().mode, Mode::Legato);
        assert_eq!(
            VoiceConfig::poly(NonZeroUsize::new(5).unwrap())
                .polyphony
                .get(),
            5
        );
        assert_eq!(VoiceConfig::default().bend_range, Semitones::new(2.0));
        let r = VoiceConfig::default().with_sostenuto(false);
        assert_eq!(
            r,
            VoiceConfig {
                sostenuto: false,
                ..VoiceConfig::default()
            }
        );
        assert_eq!(VoiceConfig::default().switchable_channels, drum_channels());
        let r = VoiceConfig::default().with_switchable_channels(Set::EMPTY);
        assert_eq!(
            r,
            VoiceConfig {
                switchable_channels: Set::EMPTY,
                ..VoiceConfig::default()
            }
        );
    }

    /// Only a note message asks about voices: a controller, a bend and a
    /// pressure never call the lookup.
    #[test]
    fn only_a_note_message_asks_about_voices() {
        let mut core = VoiceAllocator::new(POLY);
        let ch = MidiChannel::new(0).unwrap();
        let never = |_: VoiceId| -> Option<Amplitude> { panic!("asked") };
        core.receive(
            ch,
            ChannelVoice::ControlChange {
                controller: ControllerNumber::new(64).unwrap(),
                value: ControlValue::new(1 << 31),
            },
            &One,
            never,
        );
        core.receive(
            ch,
            ChannelVoice::PitchBend(BendValue::new(1 << 31)),
            &One,
            never,
        );
        core.receive(
            ch,
            ChannelVoice::ChannelPressure(ControlValue::new(1 << 31)),
            &One,
            never,
        );
    }

    /// A voice the lookup no longer knows is gone from the core's table, so its
    /// slot is free again.
    #[test]
    fn a_voice_the_instrument_dropped_frees_its_slot() {
        let mut s = Sim::new(POLY);
        for k in 60..64 {
            s.note_on(0, k);
        }
        s.end(voice_id(1));
        let c = s.note_on(0, 70);
        assert!(
            matches!(c[0], VoiceCommand::Start { steal: None, .. }),
            "{c:?}"
        );
    }

    #[test]
    fn the_oldest_gives_way_when_full() {
        let mut s = Sim::new(POLY);
        for k in 60..64 {
            s.note_on(0, k);
        }
        let c = s.note_on(0, 64);
        assert_eq!(c.len(), 1);
        assert!(matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(1)));
    }

    /// A patch that starts `.0` voices for every note.
    struct Layers(u32);
    impl Patch for Layers {
        fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            for tag in 0..self.0 {
                spec(VoiceSpec {
                    group: None,
                    scope: 0,
                    tag,
                });
            }
        }
    }

    /// A strike starts at most `MAX_SPECS` (32) voices, and a patch that asks
    /// for more is cut short, in the order it named them. The figure is this crate's
    /// (the SoundFont 2.04 specification sets no limit on the layers of a note;
    /// the largest note of the TimGM6mb font is 6, measured). A patch of 32
    /// layers is whole.
    #[test]
    fn a_strike_starts_at_most_the_cap_and_a_patch_within_it_is_whole() {
        let rules = POLY.with_polyphony(NonZeroUsize::new(64).unwrap());
        let tags = |c: &[VoiceCommand]| -> Vec<u32> {
            c.iter()
                .filter_map(|c| match c {
                    VoiceCommand::Start { spec, .. } => Some(spec.tag),
                    _ => None,
                })
                .collect()
        };
        let mut s = Sim::new(rules);
        let started = tags(&s.note_on_with(0, 60, &Layers(40)));
        assert_eq!(started, (0..32).collect::<Vec<_>>());
        let mut s = Sim::new(rules);
        let started = tags(&s.note_on_with(0, 60, &Layers(32)));
        assert_eq!(started.len(), 32);
    }

    #[test]
    fn a_released_voice_gives_way_before_a_sounding_one() {
        let mut s = Sim::new(POLY);
        for k in 60..64 {
            s.note_on(0, k);
        }
        s.note_off(0, 63);
        let c = s.note_on(0, 64);
        assert!(
            matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(4)),
            "{c:?}"
        );
    }

    #[test]
    fn never_drops_the_note_and_disturbs_nothing() {
        let mut s = Sim::new(POLY.with_steal(Steal::Never));
        for k in 60..64 {
            s.note_on(0, k);
        }
        assert!(s.note_on(0, 64).is_empty());
        assert_eq!(s.voices.len(), 4);
    }

    #[test]
    fn each_order_picks_its_voice() {
        for (order, want) in [
            (Order::Oldest, 1),
            (Order::Newest, 4),
            (Order::HighestNote, 4),
            (Order::LowestNote, 1),
        ] {
            let mut s = Sim::new(POLY.with_steal(Steal::By(order)));
            for k in 60..64 {
                s.note_on(0, k);
            }
            let c = s.note_on(0, 70);
            assert!(
                matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(want)),
                "{order:?} {c:?}"
            );
        }
        // Quietest: the voice with the lowest level; among released ones too.
        let mut s = Sim::new(POLY.with_steal(Steal::By(Order::Quietest)));
        for k in 60..64 {
            s.note_on(0, k);
        }
        s.voices[2].level = Amplitude::new(0.1).unwrap();
        let c = s.note_on(0, 70);
        assert!(
            matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(3)),
            "{c:?}"
        );
        let mut s = Sim::new(POLY);
        for k in 60..64 {
            s.note_on(0, k);
        }
        s.note_off(0, 60);
        s.note_off(0, 62);
        s.voices[2].level = Amplitude::new(0.1).unwrap();
        let c = s.note_on(0, 70);
        assert!(
            matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(3)),
            "the quieter of the released ones: {c:?}"
        );
    }

    /// A strike never takes a voice it started itself: at a full pool a pair
    /// whose first voice took the last slot drops its second.
    #[test]
    fn a_strike_does_not_steal_its_own_voices() {
        let mut s = Sim::new(POLY.with_polyphony(NonZeroUsize::new(3).unwrap()));
        s.note_on(0, 60);
        s.note_on(0, 62);
        let c = s.note_on_with(0, 64, &Pair { group: 0, scope: 0 });
        let starts: Vec<_> = c
            .iter()
            .filter_map(|x| match x {
                VoiceCommand::Start { steal, .. } => Some(*steal),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [None, Some(voice_id(1))], "{c:?}");
        assert!(
            s.voices.iter().any(|v| v.id == voice_id(4)),
            "the first layer lives"
        );
    }

    // ---- repeated keys and layers --------------------------------------

    #[test]
    fn replace_releases_the_earlier_strike_and_layer_keeps_it() {
        let mut s = Sim::new(POLY);
        s.note_on(0, 60);
        let c = s.note_on(0, 60);
        assert_eq!(c[0], release(1));
        assert!(matches!(c[1], VoiceCommand::Start { steal: None, .. }));
        let mut s = Sim::new(POLY.with_retrigger(Retrigger::Layer));
        s.note_on(0, 60);
        let c = s.note_on(0, 60);
        assert_eq!(c.len(), 1);
        assert!(matches!(c[0], VoiceCommand::Start { .. }));
        // A note-off each then ends the two strikes, the oldest first.
        assert_eq!(s.note_off(0, 60), [release(1)]);
        assert_eq!(s.note_off(0, 60), [release(2)]);
    }

    #[test]
    fn a_note_is_as_many_voices_as_the_patch_says() {
        let mut s = Sim::new(POLY);
        let c = s.note_on_with(0, 60, &Pair { group: 0, scope: 0 });
        assert_eq!(c.len(), 2);
        assert_eq!(s.note_off(0, 60).len(), 2);
    }

    // ---- exclusive groups (SF2 2.04 section 8.1.2, generator 57) --------

    const EXCLUSIVE: VoiceConfig = POLY
        .with_exclusive_groups(true)
        .with_polyphony(NonZeroUsize::new(8).unwrap());

    /// The scope of an exclusive class is the whole preset (8.1.2, generator
    /// 57, Read): a note of the class ends the sounding notes of that class
    /// in the same preset, whichever channel plays them. Two channels playing
    /// one preset share it.
    #[test]
    fn an_exclusive_group_ends_its_scopes_others_on_any_channel() {
        let mut s = Sim::new(EXCLUSIVE);
        s.note_on_with(1, 60, &Grouped { scope: 5 });
        let c = s.note_on_with(0, 62, &Grouped { scope: 5 });
        assert_eq!(c[0], VoiceCommand::Damp(voice_id(1)), "{c:?}");
    }

    /// The same group number in another preset is another group.
    #[test]
    fn a_group_number_means_nothing_across_scopes() {
        let mut s = Sim::new(EXCLUSIVE);
        s.note_on_with(0, 60, &Grouped { scope: 5 });
        let c = s.note_on_with(0, 62, &Grouped { scope: 6 });
        assert!(
            !c.iter().any(|x| matches!(x, VoiceCommand::Damp(_))),
            "{c:?}"
        );
    }

    /// The voices one strike starts (a stereo pair, both of one class) do not
    /// end each other; the next strike ends both.
    #[test]
    fn the_voices_of_one_strike_do_not_end_each_other() {
        let mut s = Sim::new(EXCLUSIVE);
        let pair = Pair { group: 7, scope: 5 };
        let c = s.note_on_with(0, 60, &pair);
        assert!(
            !c.iter().any(|x| matches!(x, VoiceCommand::Damp(_))),
            "{c:?}"
        );
        assert_eq!(s.voices.len(), 2);
        let c = s.note_on_with(0, 62, &pair);
        let damps: Vec<_> = c
            .iter()
            .filter(|x| matches!(x, VoiceCommand::Damp(_)))
            .collect();
        assert_eq!(damps.len(), 2, "{c:?}");
        // A damp is a release, not a cut: all four voices still exist.
        assert_eq!(s.voices.len(), 4);
        // Told once: a third strike damps only the second's pair.
        let c = s.note_on_with(0, 64, &pair);
        let damps: Vec<_> = c
            .iter()
            .filter(|x| matches!(x, VoiceCommand::Damp(_)))
            .collect();
        assert_eq!(damps.len(), 2, "{c:?}");
    }

    // ---- pedals, panics, reset ------------------------------------------

    // ---- velocity zero ---------------------------------------------------

    // ---- mono and legato ---------------------------------------------------

    /// A released tail is the channel's voice too: the next note cuts it.
    #[test]
    fn mono_takes_over_a_released_tail() {
        let mut s = Sim::new(MONO);
        s.note_on(0, 60);
        s.note_off(0, 60);
        let c = s.note_on(0, 62);
        assert!(
            matches!(c[..], [VoiceCommand::Start { steal: Some(v), .. }] if v == voice_id(1)),
            "{c:?}"
        );
    }

    fn starts(c: &[VoiceCommand]) -> Vec<(u64, Option<u64>, u32)> {
        c.iter()
            .filter_map(|x| match x {
                VoiceCommand::Start {
                    id, steal, spec, ..
                } => Some((id.0, steal.map(|v| v.0), spec.tag)),
                _ => None,
            })
            .collect()
    }

    /// A two-layer mono note: the first key starts both layers; the second
    /// takes each over by its tag, in place, with no stray release.
    #[test]
    fn two_layer_mono_takes_over_layer_by_layer() {
        let p = Pair { group: 0, scope: 0 };
        let mut s = Sim::new(MONO);
        let first = s.note_on_with(0, 60, &p);
        assert_eq!(starts(&first), [(1, None, 0), (2, None, 1)], "{first:?}");
        assert_eq!(first.len(), 2);
        let second = s.note_on_with(0, 62, &p);
        assert_eq!(
            starts(&second),
            [(3, Some(1), 0), (4, Some(2), 1)],
            "{second:?}"
        );
        assert_eq!(
            second.len(),
            2,
            "no release of a voice about to be taken over"
        );
        assert_eq!(s.voices.len(), 2);
    }

    /// A two-layer legato note: the first key starts both layers; the second
    /// moves each by its tag, once.
    #[test]
    fn two_layer_legato_moves_each_layer_once() {
        let p = Pair { group: 0, scope: 0 };
        let mut s = Sim::new(LEGATO);
        let first = s.note_on_with(0, 60, &p);
        assert_eq!(starts(&first), [(1, None, 0), (2, None, 1)], "{first:?}");
        assert_eq!(first.len(), 2, "no retarget of the fresh voices");
        let second = s.note_on_with(0, 62, &p);
        assert_eq!(
            second,
            [
                VoiceCommand::Retarget {
                    id: voice_id(1),
                    key: NoteNumber::new(62).unwrap(),
                    tune: Semitones::new(0.0),
                    velocity: Velocity::CENTER,
                    glide: None,
                },
                VoiceCommand::Retarget {
                    id: voice_id(2),
                    key: NoteNumber::new(62).unwrap(),
                    tune: Semitones::new(0.0),
                    velocity: Velocity::CENTER,
                    glide: None,
                },
            ]
        );
    }

    /// A layer the new key lacks is let go, and one it adds starts.
    #[test]
    fn mono_layers_follow_the_key() {
        struct Lower;
        impl Patch for Lower {
            fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
                let key = strike.key;
                spec(VoiceSpec {
                    group: None,
                    scope: 0,
                    tag: 0,
                });
                if key.get() < 61 {
                    spec(VoiceSpec {
                        group: None,
                        scope: 0,
                        tag: 1,
                    });
                }
            }
        }
        let mut s = Sim::new(LEGATO);
        let a = s.note_on_with(0, 60, &Lower);
        assert_eq!(a.len(), 2);
        let b = s.note_on_with(0, 62, &Lower);
        assert_eq!(
            b,
            [
                VoiceCommand::Retarget {
                    id: voice_id(1),
                    key: NoteNumber::new(62).unwrap(),
                    tune: Semitones::new(0.0),
                    velocity: Velocity::CENTER,
                    glide: None,
                },
                release(2)
            ]
        );
    }

    /// The layer a key keeps is taken over by tag, not by position: a patch
    /// whose upper key lacks layer 0 leaves layer 1's voice to layer 1.
    #[test]
    fn a_layer_is_taken_over_by_its_tag() {
        struct Upper;
        impl Patch for Upper {
            fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
                let key = strike.key;
                if key.get() < 61 {
                    spec(VoiceSpec {
                        group: None,
                        scope: 0,
                        tag: 0,
                    });
                }
                spec(VoiceSpec {
                    group: None,
                    scope: 0,
                    tag: 1,
                });
            }
        }
        let mut s = Sim::new(MONO);
        s.note_on_with(0, 60, &Upper);
        let c = s.note_on_with(0, 62, &Upper);
        assert_eq!(starts(&c), [(3, Some(2), 1)], "{c:?}");
        assert!(c.contains(&release(1)), "{c:?}");
    }

    /// Last-note priority with a stack of the keys that are down (this crate's rule; MIDI 1.0
    /// does not say): letting go the sounding key returns to the most recent
    /// one that is down, a mono instrument restarting there. The keys go down
    /// in an order in which the most recent one is neither the first, the
    /// highest nor the lowest.
    #[test]
    fn mono_returns_to_the_most_recent_key_that_is_down() {
        let mut s = Sim::new(MONO);
        for key in [60, 72, 64, 67] {
            s.note_on(0, key);
        }
        // Voice 4 sounds key 67. The return is to 64, then 72, then 60.
        for (lifted, returned, voice) in [(67, 64, 4), (64, 72, 5), (72, 60, 6)] {
            let back = s.note_off(0, lifted);
            assert_eq!(back.len(), 1, "{back:?}");
            assert!(
                matches!(back[0], VoiceCommand::Start { key: k, steal: Some(v), .. } if k == NoteNumber::new(returned).unwrap() && v == voice_id(voice)),
                "{back:?}"
            );
        }
        // 60 is the last one down: letting it go releases.
        assert_eq!(s.note_off(0, 60), [release(7)]);
    }

    /// Legato returns by moving the voice, with that key's own velocity, to the
    /// most recent key that is down.
    #[test]
    fn legato_returns_without_an_attack() {
        let mut s = Sim::new(LEGATO);
        let velocity = |key: u8| Velocity::new(u16::from(key) << 8);
        for key in [60, 72, 64, 67] {
            s.send(
                0,
                ChannelVoice::NoteOn {
                    note: NoteNumber::new(key).unwrap(),
                    velocity: velocity(key),
                    attribute: Attribute::NoAttributeData,
                },
                &One,
            );
        }
        for (lifted, returned) in [(67, 64), (64, 72), (72, 60)] {
            assert_eq!(
                s.note_off(0, lifted),
                [VoiceCommand::Retarget {
                    id: voice_id(1),
                    key: NoteNumber::new(returned).unwrap(),
                    tune: Semitones::new(0.0),
                    velocity: velocity(returned),
                    glide: None,
                }]
            );
        }
        assert_eq!(s.note_off(0, 60), [release(1)]);
    }

    /// A key down under the sounding one is let go with no sound change, and
    /// the sounding one's release then releases.
    #[test]
    fn a_key_under_the_top_is_let_go_silently() {
        let mut s = Sim::new(LEGATO);
        s.note_on(0, 60);
        s.note_on(0, 64);
        assert!(s.note_off(0, 60).is_empty());
        assert_eq!(s.note_off(0, 64), [release(1)]);
    }

    // ---- the receiver's events -----------------------------------------

    /// What the receiver says of a note reaches each of its voices: a release
    /// with the Note Off's velocity (the centre one when a note had no Note
    /// Off), a recapture, a move that names the voice and a cut.
    #[test]
    fn each_receiver_event_becomes_a_command_for_the_notes_voices() {
        let pair = Pair { group: 0, scope: 0 };
        let mut s = Sim::new(POLY.with_redamper(true));
        s.note_on_with(0, 60, &pair);
        let off = ChannelVoice::NoteOff {
            note: NoteNumber::new(60).unwrap(),
            velocity: Velocity::new(0x1234),
            attribute: Attribute::NoAttributeData,
        };
        s.control_change(0, 64, 127);
        assert_eq!(s.send(0, off, &pair), []);
        assert_eq!(s.core.phase(voice_id(2)), Some(Phase::Pedal));
        let released = |n| VoiceCommand::Release {
            id: voice_id(n),
            velocity: Velocity::new(0x1234),
        };
        assert_eq!(s.control_change(0, 64, 0), [released(1), released(2)]);
        assert_eq!(
            s.control_change(0, 64, 127),
            [
                VoiceCommand::Recapture(voice_id(1)),
                VoiceCommand::Recapture(voice_id(2))
            ]
        );
        s.control_change(0, 84, 60);
        let moved = s.note_on_with(0, 64, &pair);
        assert!(
            matches!(
                moved[..],
                [
                    VoiceCommand::Retarget { id: first, .. },
                    VoiceCommand::Retarget { id: second, .. }
                ] if first == voice_id(1) && second == voice_id(2)
            ),
            "{moved:?}"
        );
        s.control_change(0, 64, 0);
        assert_eq!(s.control_change(0, 123, 0), [release(1), release(2)]);
        assert_eq!(
            s.control_change(0, 120, 0),
            [
                VoiceCommand::Cut(voice_id(1)),
                VoiceCommand::Cut(voice_id(2))
            ]
        );
    }

    /// M2-104 section 7.4.2: a note's attribute is its Note On's, so a key that
    /// is down when a Mono channel returns to it starts with its Attribute Pitch
    /// 7.9 again.
    #[test]
    fn a_key_returned_to_keeps_its_note_on_attribute() {
        let pitch = Pitch::from_q7_9((72 << 9) | 256);
        let mut s = Sim::new(MONO);
        s.send(
            0,
            ChannelVoice::NoteOn {
                note: NoteNumber::new(60).unwrap(),
                velocity: Velocity::CENTER,
                attribute: Attribute::Pitch7_9(pitch),
            },
            &One,
        );
        s.note_on(0, 62);
        let back = s.note_off(0, 62);
        assert!(
            matches!(
                back[..],
                [
                    VoiceCommand::Start { .. },
                    VoiceCommand::Control {
                        control: NoteControl::Pitch(told),
                        ..
                    }
                ] if told.to_semitones() == Semitones::new(72.5)
            ),
            "{back:?}"
        );
    }

    /// A MIDI 1.0 registered parameter is read by `translate` as the MIDI 2.0
    /// message `receive` takes (M2-104 Appendix D.3.3).
    #[test]
    fn a_translated_midi1_registered_parameter_retunes_its_channel() {
        let mut s = Sim::new(POLY);
        let channel = MidiChannel::MIN;
        s.send(0, ChannelVoice::PitchBend(BendValue::MAX), &One);
        // RPN 00/00, then its Data Entry MSB: 12 semitones.
        let mut told = None;
        for (number, value) in [(101, 0), (100, 0), (6, 12)] {
            let message = channel_voice::Message::ControlChange {
                controller: ControllerNumber::new(number).unwrap(),
                value: U7::new(value).unwrap(),
            };
            if let Some(voice) = s.core.translate(channel, message) {
                told = Some(s.send(0, voice, &One));
            }
        }
        let retune = VoiceCommand::Retune {
            channel,
            bend: Semitones::new(12.0),
        };
        assert_eq!(told, Some(vec![retune]));
    }

    /// A MIDI 2.0 Note On at velocity 0 is a Note On (M2-104 section 7.4.2),
    /// played as quietly as there is.
    #[test]
    fn a_midi2_note_on_at_velocity_zero_starts_at_velocity_one() {
        let mut s = Sim::new(POLY);
        let on = ChannelVoice::NoteOn {
            note: NoteNumber::new(62).unwrap(),
            velocity: Velocity::MIN,
            attribute: Attribute::NoAttributeData,
        };
        let c = s.send(0, on, &One);
        assert!(
            matches!(c[..], [VoiceCommand::Start { velocity, .. }] if velocity == Velocity::new(1)),
            "{c:?}"
        );
    }

    /// A strike whose voice another took has nothing to release, so a Note Off of
    /// its key is for the next strike that sounds.
    #[test]
    fn a_note_off_skips_a_strike_whose_voice_was_taken() {
        let mut s = Sim::new(
            POLY.with_retrigger(Retrigger::Layer)
                .with_polyphony(NonZeroUsize::new(1).unwrap()),
        );
        s.note_on(0, 60);
        s.note_on(0, 60);
        assert_eq!(s.note_off(0, 60), [release(2)]);
        assert_eq!(s.note_off(0, 60), []);
    }

    /// A note the core released (Replace) is kept open by nothing: `holds` agrees
    /// with `phase`.
    #[test]
    fn nothing_keeps_a_replaced_note_open() {
        let mut s = Sim::new(POLY);
        s.note_on(0, 60);
        s.note_on(0, 60);
        assert_eq!(s.core.phase(voice_id(1)), Some(Phase::Releasing));
        assert_eq!(s.core.holds(voice_id(1)), None);
        assert!(s.core.holds(voice_id(2)).is_some_and(|h| h.is_key_down()));
    }

    /// A voice the instrument ended (a sampler's, at its sample's end) is not
    /// returned to: the return starts a fresh voice, in both mono modes.
    #[test]
    fn a_return_never_names_a_voice_the_instrument_ended() {
        // The sounding voice: legato moved voice 1, mono started voice 2.
        for (rules, sounding) in [(LEGATO, 1), (MONO, 2)] {
            let mut s = Sim::new(rules);
            s.note_on(0, 60);
            s.note_on(0, 64);
            s.end(voice_id(sounding));
            let c = s.note_off(0, 64);
            assert!(
                matches!(c[..], [VoiceCommand::Start { key: k, steal: None, .. }] if k == NoteNumber::new(60).unwrap()),
                "{:?}: {c:?}",
                rules.mode
            );
        }
    }

    /// The rapid termination of an exclusive class is a release of the
    /// instrument's own choosing (SF2 2.04 section 8.1.2, generator 57), told
    /// once: a damped voice counts as released, so a later note-off, pedal or
    /// All Notes Off has nothing to release in it, a panic still cuts it, and
    /// it is the first to give way when the pool is full.
    #[test]
    fn a_damped_voice_counts_as_released_and_is_told_once() {
        let mut s = Sim::new(EXCLUSIVE.with_polyphony(NonZeroUsize::new(2).unwrap()));
        s.note_on_with(0, 60, &Grouped { scope: 5 });
        let c = s.note_on_with(0, 62, &Grouped { scope: 5 });
        assert_eq!(c[0], VoiceCommand::Damp(voice_id(1)), "{c:?}");
        assert!(
            s.note_off(0, 60).is_empty(),
            "a damped voice has nothing left to release"
        );
        let c = s.note_on_with(0, 64, &Grouped { scope: 5 });
        assert_eq!(
            c.iter()
                .filter(|x| matches!(x, VoiceCommand::Damp(_)))
                .count(),
            1,
            "only the second voice is damped now: {c:?}"
        );
        // Full pool (2): the third strike took the first voice's slot (a
        // released one goes first), so the second is damped and the third is
        // down; a fourth takes the second, never the third, which is down.
        let c = s.note_on_with(0, 65, &One);
        assert!(
            c.iter().any(
                |x| matches!(x, VoiceCommand::Start { steal: Some(v), .. } if *v == voice_id(1) || *v == voice_id(2))
            ),
            "a released voice gives way: {c:?}"
        );
        assert!(
            !c.iter().any(
                |x| matches!(x, VoiceCommand::Start { steal: Some(v), .. } if *v == voice_id(3))
            ),
            "the voice that is down stays: {c:?}"
        );
    }

    /// A mono note of an exclusive class ends the others of its class even when
    /// it takes its own channel's voice over in place.
    #[test]
    fn a_mono_takeover_still_ends_its_exclusive_class() {
        let mut s = Sim::new(MONO.with_exclusive_groups(true));
        s.note_on(0, 60);
        s.note_on_with(1, 62, &Grouped { scope: 5 });
        let c = s.note_on_with(0, 64, &Grouped { scope: 5 });
        assert!(c.contains(&VoiceCommand::Damp(voice_id(2))), "{c:?}");
        assert!(
            c.iter().any(
                |x| matches!(x, VoiceCommand::Start { steal: Some(v), .. } if *v == voice_id(1))
            ),
            "the takeover itself is not cut: {c:?}"
        );
    }

    // ---- bends -------------------------------------------------------------
    // ---- a pedal or a panic is its channel's ----------------------------------

    // ---- liveness and cost -----------------------------------------------

    /// Liveness is read when a note starts: a voice that ended is forgotten
    /// then, its slot is free for the new note, and a command that named it
    /// in between was for a voice the instrument no longer has.
    #[test]
    fn a_voice_that_ended_is_forgotten_when_the_next_note_starts() {
        let mut s = Sim::new(POLY);
        for k in 60..64 {
            s.note_on(0, k);
        }
        s.note_off(0, 60);
        s.end(voice_id(1));
        // A pedal lifting still names nothing it should not: 1 is already released.
        let c = s.note_on(0, 64);
        assert!(
            matches!(c[0], VoiceCommand::Start { steal: None, .. }),
            "{c:?}"
        );
        assert!(
            s.note_off(0, 60).is_empty(),
            "nothing left of the ended voice"
        );
    }

    /// The core allocates nothing after `new`: its tables never outgrow their
    /// capacity.
    #[test]
    fn receive_never_grows_its_tables() {
        let mut s = Sim::new(POLY);
        let (n, o, r) = (
            s.core.notes.capacity(),
            s.core.out.capacity(),
            s.core.retired.capacity(),
        );
        for i in 0..200u8 {
            s.note_on(i % 2, 40 + i % 30);
            if i % 3 == 0 {
                s.note_off(i % 2, 40 + (i + 5) % 30);
            }
            if i % 7 == 0 {
                s.control_change(i % 2, 123, 0);
            }
            if i % 11 == 0 {
                s.control_change(i % 2, 64, 127 * (i % 2));
            }
        }
        assert_eq!(
            (
                s.core.notes.capacity(),
                s.core.out.capacity(),
                s.core.retired.capacity()
            ),
            (n, o, r)
        );
    }

    /// Every note has a per-note id of its own, above the ids a (channel,
    /// note) pair names: two notes on one number differ, and a reset reuses
    /// none.
    #[test]
    fn every_note_takes_a_per_note_id_of_its_own() {
        let mut s = Sim::new(POLY);
        let mut seen = Vec::new();
        for i in 0..300u32 {
            if i == 150 {
                s.core.reset();
            }
            s.note_on(0, 60);
            let newest = s.core.notes.iter().max_by_key(|n| n.id).unwrap().note;
            assert!(newest > NoteId::MAX_CHANNEL_NOTE);
            assert!(!seen.contains(&newest), "strike {i}");
            seen.push(newest);
        }
    }

    // ---- per-note controllers (M2-104 section 7.4) ----------------------

    /// 60.0 as a Registered Per-Note Controller #3 word (Q7.25).
    const PITCH_60: u32 = 60 << 25;

    fn per_note_controller(
        sim: &mut Sim,
        channel: u8,
        key: u8,
        controller: RegisteredPerNoteController,
        value: u32,
    ) {
        let commands = sim.send(
            channel,
            ChannelVoice::RegisteredPerNoteController {
                note: NoteNumber::new(key).unwrap(),
                controller: MaybeReserved::Value(controller),
                value: ControlValue::new(value),
            },
            &One,
        );
        assert!(
            commands
                .iter()
                .all(|command| matches!(command, VoiceCommand::Control { .. }))
        );
    }

    fn controlled_voices(c: &[VoiceCommand]) -> Vec<VoiceId> {
        c.iter()
            .filter_map(|c| match c {
                VoiceCommand::Control { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// M2-104 section 7.4.15.2: a value is for the note, and a note a patch
    /// makes of several voices is one note: every voice of the strike takes it.
    #[test]
    fn every_voice_of_a_strike_takes_the_per_note_value() {
        let mut s = Sim::new(POLY);
        per_note_controller(
            &mut s,
            0,
            5,
            RegisteredPerNoteController::Pitch7_25,
            PITCH_60,
        );
        let c = s.note_on_with(0, 5, &Pair { group: 0, scope: 0 });
        assert_eq!(
            controlled_voices(&c),
            vec![voice_id(1), voice_id(2)],
            "{c:?}"
        );
    }

    // ---- channel controllers, glide and legato -----------------------------

    fn glide_of(c: &[VoiceCommand]) -> Option<Glide> {
        c.iter().find_map(|x| match x {
            VoiceCommand::Start { glide, .. } | VoiceCommand::Retarget { glide, .. } => *glide,
            _ => None,
        })
    }

    fn registered(index: u8, value: u32) -> ChannelVoice {
        ChannelVoice::RegisteredController {
            controller: Rpn::new(U7::MIN, U7::new(index).unwrap()),
            value: ControlValue::new(value),
        }
    }

    /// A glide takes the time of the channel's Portamento Time: at CC 5 = 0, the
    /// fastest rate of GM2 section 3.3.3's figure (1,000 cent/msec), 400 cents
    /// take 0.4 ms.
    #[test]
    fn a_portamento_control_glides_at_the_fastest_time_by_default() {
        let mut s = Sim::new(POLY);
        s.control_change(0, 84, 60);
        let glide = glide_of(&s.note_on(0, 64)).expect("the note glides");
        assert_eq!(glide.time, Seconds::new(0.0004), "{glide:?}");
    }

    /// GM2 section 3.3.3's rate gives the interval its time: at CC 5 = 127 (0.01
    /// cent/msec, the figure's slowest) a semitone takes 10 s; and at 0 (1,000
    /// cent/msec) an octave takes 1.2 ms.
    #[test]
    fn a_glide_takes_the_time_cc_5_sets() {
        let mut s = Sim::new(POLY);
        s.control_change(0, 65, 127);
        s.note_on(0, 62);
        s.control_change(0, 5, 127);
        let g = glide_of(&s.note_on(0, 63)).expect("on");
        assert!((g.time.get() - 10.0).abs() < 1e-3, "{g:?}");
        s.control_change(0, 5, 0);
        let g = glide_of(&s.note_on(0, 75)).expect("on");
        assert_eq!(g.time, Seconds::new(0.0012), "{g:?}");
    }

    /// CA-026: RPN 5 scales Control Change 1; GM2 section 3.3.2 has the depth of
    /// change at the maximum value be the Modulation Depth Range, section 3.4.4:
    /// default +/-50 cents, and MSB 01H with LSB 00H is one semitone.
    #[test]
    fn the_modulation_depth_range_scales_the_wheel() {
        let mut s = Sim::new(POLY);
        s.control_change(0, 1, 127);
        s.control_change(0, 33, 127);
        let depth = |s: &Sim| {
            let c = s.core.channel(MidiChannel::new(0).unwrap());
            modulation_depth(c.modulation(), c.modulation_range()).get()
        };
        assert_eq!(depth(&s), 50.0);
        s.send(0, registered(5, 1 << 25), &One);
        assert_eq!(depth(&s), 100.0);
    }

    // ---- random streams ------------------------------------------------

    /// A draw in `0..n` from the stream.
    fn random_below(rng: &mut SplitMix64, n: u64) -> u64 {
        rng.next_u64() % n
    }

    /// One voice per note, in an exclusive group by the key's parity.
    struct Parity;
    impl Patch for Parity {
        fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            let key = strike.key;
            spec(VoiceSpec {
                group: NonZeroU16::new(u16::from(key.get() % 2) + 1),
                scope: 0,
                tag: 0,
            });
        }
    }

    /// M1 p.25: All Sound Off silences every note sounding on its channel. No
    /// voice of the channel is left, whatever moved its sound away from the
    /// note rules before: a Mono takeover, a Portamento Control, an exclusive
    /// group's damping, a pedal or a release still running.
    #[test]
    fn all_sound_off_leaves_no_voice_on_its_channel() {
        for stream in 0..600u64 {
            let mut rng =
                SplitMix64::new(0x5EED ^ (stream + 1).wrapping_mul(0xD1B5_4A32_D192_ED03));
            let rules = POLY
                .with_mode([Mode::Poly, Mode::Mono, Mode::Legato][(stream % 3) as usize])
                .with_polyphony(NonZeroUsize::new(6).unwrap())
                .with_exclusive_groups(true)
                .with_redamper(true)
                .with_retrigger(if stream % 2 == 0 {
                    Retrigger::Replace
                } else {
                    Retrigger::Layer
                });
            let mut s = Sim::new(rules);
            for _ in 0..120 {
                let c = random_below(&mut rng, 2) as u8;
                let k = 40 + random_below(&mut rng, 8) as u8;
                let down = if random_below(&mut rng, 2) == 0 {
                    127
                } else {
                    0
                };
                match random_below(&mut rng, 14) {
                    0..=3 => {
                        s.note_on_with(c, k, &Parity);
                    }
                    4..=6 => {
                        s.note_off_with(c, k, &Parity);
                    }
                    7 => {
                        s.control_change(c, [64, 65, 66, 68][(k % 4) as usize], down);
                    }
                    8 => {
                        s.control_change(c, 84, k);
                    }
                    9 => {
                        let number = [123, 126, 127][(k % 3) as usize];
                        s.control_change(c, number, u8::from(number == 126));
                    }
                    10 => {
                        if !s.voices.is_empty() {
                            let at = random_below(&mut rng, s.voices.len() as u64) as usize;
                            let gone = s.voices[at].id;
                            s.end(gone);
                        }
                    }
                    _ => {
                        s.control_change(c, 120, 0);
                        let left = s.core.notes.iter().filter(|n| n.channel.get() == c);
                        assert_eq!(left.count(), 0, "stream {stream}: channel {c}");
                    }
                }
            }
        }
    }

    /// Random streams of notes (one and two layers), pedals, panics and
    /// resets, in every mode and strategy, against what must hold after every
    /// message:
    /// - never more voices than the polyphony;
    /// - `Steal::Never` disturbs no sounding voice when it drops a note;
    /// - a mono or legato channel has at most one unreleased voice for each
    ///   layer, all on the key at the top of its key stack when it has one;
    /// - after every key and pedal is let go, no note is unreleased;
    /// - every command names a voice the instrument has.
    #[test]
    fn random_streams_keep_their_invariants() {
        for stream in 0..400u64 {
            let mut rng = SplitMix64::new(
                0x9E37_79B9_7F4A_7C15 ^ (stream + 1).wrapping_mul(0xD1B5_4A32_D192_ED03),
            );
            let mode = [Mode::Poly, Mode::Mono, Mode::Legato][(stream % 3) as usize];
            let steal = [
                Steal::By(Order::Oldest),
                Steal::By(Order::Newest),
                Steal::By(Order::Quietest),
                Steal::By(Order::HighestNote),
                Steal::By(Order::LowestNote),
                Steal::Never,
            ][((stream / 3) % 6) as usize];
            let rules = POLY
                .with_mode(mode)
                .with_steal(steal)
                .with_polyphony(NonZeroUsize::new(6).unwrap())
                .with_retrigger(if stream % 2 == 0 {
                    Retrigger::Replace
                } else {
                    Retrigger::Layer
                });
            let layers = stream % 4 >= 2;
            let mut s = Sim::new(rules);
            // What the keys are, in the order they went down.
            let mut order: [Vec<u8>; 2] = [vec![], vec![]];
            let mut pedal = [false; 2];
            let mut sostenuto_down = [false; 2];
            // Each channel's Mono or Poly flag, which the Mode messages move.
            let mut mono = [mode != Mode::Poly; 2];
            // Voices a pedal kept from when the channel was Poly: a Mono
            // channel takes over one a layer and leaves the others to the pedal.
            let mut from_poly: [Vec<VoiceId>; 2] = [vec![], vec![]];
            let pair = Pair { group: 0, scope: 0 };
            for _ in 0..80 {
                let c = random_below(&mut rng, 2) as u8;
                let channel_index = usize::from(c);
                // Many distinct keys, so a Mono channel keeps a long stack.
                let k = 40 + random_below(&mut rng, 24) as u8;
                let before: Vec<VoiceId> = s.voices.iter().map(|v| v.id).collect();
                let full = s.voices.len() >= 6;
                let choice = random_below(&mut rng, 16);
                let is_note_message = choice <= 8;
                let commands = match choice {
                    0..=4 => {
                        order[channel_index].retain(|&x| x != k);
                        order[channel_index].push(k);
                        if layers {
                            s.note_on_with(c, k, &pair)
                        } else {
                            s.note_on(c, k)
                        }
                    }
                    5..=8 => {
                        order[channel_index].retain(|&x| x != k);
                        if layers {
                            s.note_off_with(c, k, &pair)
                        } else {
                            s.note_off(c, k)
                        }
                    }
                    9 => {
                        pedal[channel_index] = !pedal[channel_index];
                        s.control_change(c, 64, if pedal[channel_index] { 127 } else { 0 })
                    }
                    10 => {
                        order[channel_index].clear();
                        let number =
                            [120, 123, 124, 125, 126, 127][random_below(&mut rng, 6) as usize];
                        match number {
                            126 => {
                                if !mono[channel_index] {
                                    from_poly[channel_index] = s
                                        .core
                                        .notes
                                        .iter()
                                        .filter(|n| n.channel.get() == c)
                                        .map(|n| n.id)
                                        .collect();
                                }
                                mono[channel_index] = true;
                            }
                            127 => mono[channel_index] = false,
                            _ => {}
                        }
                        s.control_change(c, number, u8::from(number == 126))
                    }
                    11 => {
                        pedal[channel_index] = false;
                        sostenuto_down[channel_index] = false;
                        s.control_change(c, 121, 0)
                    }
                    12 => {
                        sostenuto_down[channel_index] = !sostenuto_down[channel_index];
                        s.control_change(
                            c,
                            66,
                            if sostenuto_down[channel_index] {
                                127
                            } else {
                                0
                            },
                        )
                    }
                    _ => {
                        // The instrument ends a voice by itself (a sample ran
                        // out): the core is told at the next note message.
                        if !s.voices.is_empty() {
                            let at = random_below(&mut rng, s.voices.len() as u64) as usize;
                            let gone = s.voices[at].id;
                            s.end(gone);
                        }
                        vec![]
                    }
                };
                assert!(
                    s.voices.len() <= 6,
                    "stream {stream}: {} voices",
                    s.voices.len()
                );
                if is_note_message {
                    // Every command names a voice the instrument has, or one
                    // this very message starts.
                    for command in &commands {
                        let named = match *command {
                            VoiceCommand::Release { id, .. }
                            | VoiceCommand::Cut(id)
                            | VoiceCommand::Damp(id)
                            | VoiceCommand::Recapture(id)
                            | VoiceCommand::Retarget { id, .. }
                            | VoiceCommand::Tune { id, .. }
                            | VoiceCommand::Control { id, .. }
                            | VoiceCommand::ResetControls(id) => Some(id),
                            VoiceCommand::Start { steal, .. } => steal,
                            VoiceCommand::Retune { .. } | VoiceCommand::Role { .. } => None,
                        };
                        if let Some(v) = named {
                            assert!(
                                before.contains(&v) || starts_in(&commands, v),
                                "stream {stream}: {command:?} names a voice the instrument lacks"
                            );
                        }
                    }
                    // And the core keeps no voice the instrument lacks.
                    assert!(
                        s.core
                            .notes
                            .iter()
                            .all(|n| s.voices.iter().any(|v| v.id == n.id)),
                        "stream {stream}: the core holds a voice the instrument ended"
                    );
                }
                if steal == Steal::Never && full && !mono[channel_index] && choice <= 4 {
                    assert!(
                        before.iter().all(|b| s.voices.iter().any(|v| v.id == *b)),
                        "stream {stream}: Never disturbed a voice: {commands:?}"
                    );
                }
                {
                    for channel_number in
                        (0..2u8).filter(|&channel_number| mono[usize::from(channel_number)])
                    {
                        // The receiver's keys that are down are the stream's, in
                        // the order struck.
                        let keys: Vec<u8> = s
                            .core
                            .channel_notes()
                            .keys_down(MidiChannel::new(channel_number).unwrap())
                            .map(|down| down.key.get())
                            .collect();
                        assert_eq!(
                            keys,
                            order[usize::from(channel_number)],
                            "stream {stream}: channel {channel_number}'s keys"
                        );
                        let unreleased: Vec<&Note> = s
                            .core
                            .notes
                            .iter()
                            .filter(|n| n.channel.get() == channel_number && !n.released)
                            .filter(|n| !from_poly[usize::from(channel_number)].contains(&n.id))
                            .collect();
                        let layers_n = if layers { 2 } else { 1 };
                        for tag in 0..layers_n {
                            assert!(
                                unreleased.iter().filter(|n| n.tag == tag).count() <= 1,
                                "stream {stream}: two unreleased voices of layer {tag} on channel {channel_number}"
                            );
                        }
                        if let Some(&top) = keys.last() {
                            assert!(
                                unreleased.iter().all(|n| n.key.get() == top),
                                "stream {stream}: channel {channel_number} sounds {:?}, the last key down is {top}",
                                unreleased.iter().map(|n| n.key).collect::<Vec<_>>()
                            );
                        }
                    }
                }
            }
            // Let everything go.
            for c in 0..2u8 {
                if pedal[usize::from(c)] {
                    s.control_change(c, 64, 0);
                }
                if sostenuto_down[usize::from(c)] {
                    s.control_change(c, 66, 0);
                }
                // A mono channel that returned to a key that is down needs the keys
                // let go again to reach the last.
                for _ in 0..2 {
                    for k in 40..64u8 {
                        if layers {
                            s.note_off_with(c, k, &pair);
                        } else {
                            s.note_off(c, k);
                        }
                    }
                }
            }
            assert!(
                s.core.notes.iter().all(|n| n.released),
                "stream {stream}: a note is still unreleased after every key and pedal went: {:?}",
                s.core.notes.iter().filter(|n| !n.released).count()
            );
        }
    }

    fn starts_in(commands: &[VoiceCommand], v: VoiceId) -> bool {
        commands
            .iter()
            .any(|c| matches!(c, VoiceCommand::Start { id, .. } if *id == v))
    }
    // ---- the chase ------------------------------------------------------

    /// A Note Off ends one strike, and with it every voice of the strike.
    #[test]
    fn a_note_off_releases_every_voice_of_one_strike() {
        let pair = Pair { group: 0, scope: 0 };
        let mut s = Sim::new(POLY.with_retrigger(Retrigger::Layer));
        s.note_on_with(0, 60, &pair);
        s.note_on_with(0, 60, &pair);
        assert_eq!(s.note_off(0, 60), [release(1), release(2)]);
        assert_eq!(s.note_off(0, 60), [release(3), release(4)]);
        assert_eq!(s.note_off(0, 60), []);
    }

    /// A Per-Note Pitch Bend of `key`.
    fn per_note_bend(key: u8, value: u32) -> ChannelVoice {
        ChannelVoice::PerNotePitchBend {
            note: NoteNumber::new(key).unwrap(),
            value: BendValue::new(value),
        }
    }

    /// The voices told a per-note value.
    fn controlled(commands: &[VoiceCommand]) -> Vec<VoiceId> {
        commands
            .iter()
            .filter_map(|command| match command {
                VoiceCommand::Control { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// A damped voice still sounds, so it follows its number's per-note values
    /// (M2-104 section 7.4.5, p. 51) until the instrument no longer has it. It
    /// is no Portamento Control's source: the note that names its key starts.
    #[test]
    fn a_damped_voice_follows_its_per_note_values_until_it_ends() {
        let mut s = Sim::new(POLY.with_exclusive_groups(true));
        let class = Grouped { scope: 0 };
        s.note_on_with(0, 60, &class);
        let damped = s.note_on_with(0, 62, &class);
        assert_eq!(damped[0], VoiceCommand::Damp(voice_id(1)));
        let bent = s.send(0, per_note_bend(60, 0xC000_0000), &One);
        assert_eq!(controlled(&bent), [voice_id(1)]);
        s.control_change(0, 84, 60);
        let next = s.note_on(0, 64);
        assert!(
            matches!(next[0], VoiceCommand::Start { glide: Some(_), .. }),
            "{next:?}"
        );
        s.end(voice_id(1));
        s.note_on(0, 65);
        let bent = s.send(0, per_note_bend(60, 0x4000_0000), &One);
        assert_eq!(controlled(&bent), []);
    }

    /// Two layers on the keys below 62, one above.
    struct Split;
    impl Patch for Split {
        fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            let key = strike.key;
            for tag in 0..if key.get() < 62 { 2 } else { 1 } {
                spec(VoiceSpec {
                    group: None,
                    scope: 0,
                    tag,
                });
            }
        }
    }

    /// A layer the new key of a mono or legato channel lacks is released and
    /// still sounds, so it follows the per-note values of the number it was
    /// struck on (M2-104 section 7.4.5, p. 51).
    #[test]
    fn a_released_layer_follows_the_per_note_values_of_its_number() {
        for rules in [MONO, LEGATO] {
            let mut s = Sim::new(rules);
            s.note_on_with(0, 60, &Split);
            s.note_on_with(0, 62, &Split);
            let bent = s.send(0, per_note_bend(60, 0xC000_0000), &Split);
            assert_eq!(controlled(&bent), [voice_id(2)], "{:?}", rules.mode);
        }
    }

    // ---- what the receiver says beside the notes ------------------------

    /// A Program Change that switches a channel's role is told, once.
    #[test]
    fn a_program_change_that_switches_a_channels_role_is_told() {
        let channel = MidiChannel::new(10).unwrap();
        let mut s = Sim::new(POLY);
        let percussion = program_change(0, Some(PERCUSSION_BANK));
        let told = VoiceCommand::Role {
            channel,
            role: Role::Rhythm,
        };
        assert_eq!(s.send(10, percussion, &One), [told]);
        assert_eq!(s.core.role(channel), Role::Rhythm);
        assert_eq!(s.send(10, percussion, &One), []);
        // Channel 1 is not one that switches.
        assert_eq!(s.send(0, percussion, &One), []);
    }

    /// Bank 78H switches the channels the rules name, and no other (GM2
    /// section 3.3.1).
    #[test]
    fn the_switchable_channels_are_the_rules() {
        let third = MidiChannel::new(2).unwrap();
        let tenth = MidiChannel::new(9).unwrap();
        let percussion = program_change(0, Some(PERCUSSION_BANK));
        for (rules, switched, kept) in [
            (POLY, tenth, third),
            (
                POLY.with_switchable_channels([third].into_iter().collect()),
                third,
                tenth,
            ),
        ] {
            let mut s = Sim::new(rules);
            assert_eq!(
                s.send(switched.get(), percussion, &One),
                [VoiceCommand::Role {
                    channel: switched,
                    role: Role::Rhythm,
                }]
            );
            assert_eq!(s.send(kept.get(), percussion, &One), []);
            assert_eq!(s.core.role(kept), Role::Melody);
        }
    }

    /// The Standard Set's hi-hats, which General MIDI 2 names a group, and a
    /// bass drum and snare that only this patch names one.
    struct Kit;
    impl Patch for Kit {
        fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            let key = strike.key;
            let group = if matches!(key.get(), 42 | 46) { 1 } else { 2 };
            spec(VoiceSpec {
                group: NonZeroU16::new(group),
                scope: 0,
                tag: 0,
            });
        }
    }

    /// General MIDI 2 section 2.8.1: on a Rhythm Channel a note of an exclusive
    /// percussion group mutes the group's sounding notes, with the patch's
    /// groups on or off. The voice is cut once, and the patch's group of the
    /// same keys finds nothing left to damp; a group the patch adds is damped
    /// as any is.
    #[test]
    fn a_drum_sets_exclusive_group_is_cut_and_only_a_patchs_own_group_is_damped() {
        for rules in [POLY, EXCLUSIVE] {
            let patch_groups = rules.exclusive_groups;
            let mut s = Sim::new(rules.with_rhythm_channels(drum_channels()));
            let open = s.note_on_with(9, 46, &Kit);
            assert!(matches!(open[..], [VoiceCommand::Start { .. }]), "{open:?}");
            let closed = s.note_on_with(9, 42, &Kit);
            assert!(
                matches!(closed[..], [VoiceCommand::Cut(id), VoiceCommand::Start { .. }]
                    if id == voice_id(1)),
                "{closed:?}"
            );
            s.note_on_with(9, 36, &Kit);
            let snare = s.note_on_with(9, 38, &Kit);
            if patch_groups {
                assert!(
                    matches!(snare[..], [VoiceCommand::Damp(id), VoiceCommand::Start { .. }]
                        if id == voice_id(3)),
                    "{snare:?}"
                );
            } else {
                assert!(
                    matches!(snare[..], [VoiceCommand::Start { .. }]),
                    "{snare:?}"
                );
            }
        }
    }

    /// The Drum Set a Program Change chooses says which keys a Note Off ends
    /// (GM2 section 2.8.1: note 88 of the Orchestra Set), so it reaches the
    /// receiver.
    #[test]
    fn a_drum_sets_program_change_says_which_keys_a_note_off_ends() {
        let mut s = Sim::new(POLY.with_rhythm_channels(drum_channels()));
        s.note_on(9, 88);
        assert_eq!(s.note_off(9, 88), []);
        s.send(9, program_change(ORCHESTRA_SET.get(), None), &One);
        s.note_on(9, 88);
        assert_eq!(s.note_off(9, 88), [release(2)]);
    }

    /// The chase is addressed to the Group asked for, whatever Group the
    /// receiver inside was built for.
    #[test]
    fn a_chase_is_addressed_to_the_group_asked_for() {
        let mut s = Sim::new(POLY);
        s.send(0, ChannelVoice::ChannelPressure(ControlValue::MAX), &One);
        let group = Group::new(3).unwrap();
        let mut groups = Vec::new();
        s.core.chase(group, |ump| match ump.decode() {
            Ok(Message::Midi2ChannelVoice(address, _)) => groups.push(address.group),
            other => panic!("MIDI 2.0 voice: {other:?}"),
        });
        assert_eq!(groups, [group]);
    }

    /// A fresh core fed the chase taken after a General MIDI 2 System On has
    /// each channel's role and mode: the System On, which the chase writes
    /// first and on the Group asked for, takes it out of rules that start in
    /// Mono with a Rhythm Channel no Program Change can switch.
    #[test]
    fn a_chase_after_a_system_on_gives_a_fresh_core_the_roles_and_modes() {
        let rules = MONO.with_rhythm_channels([MidiChannel::new(2).unwrap()].into_iter().collect());
        let mut writer = Sim::new(rules);
        writer.core.apply_universal(Addressed {
            device_id: Recipient::AllCall,
            message: Universal::NonRealTime(universal::NonRealTime::GeneralMidi(
                gm::Mode::Level2SystemOn,
            )),
        });
        // A Mono Mode On, and Channel 11 made a Rhythm Channel.
        writer.control_change(0, 126, 1);
        writer.send(10, program_change(0, Some(PERCUSSION_BANK)), &One);

        let group = Group::new(3).unwrap();
        let mut packets = Vec::new();
        writer.core.chase(group, |ump| packets.push(ump));
        assert!(packets.len() <= VoiceAllocator::CHASE_MESSAGES);
        assert!(packets.iter().all(|ump| ump.group() == Some(group)));

        let mut successor = Sim::new(rules);
        let mut reader = universal::Reader::new(group, DeviceId::DEFAULT);
        for ump in packets {
            if let Ok(Message::Midi2ChannelVoice(address, voice)) = ump.decode() {
                successor.send(address.channel.get(), voice, &One);
            } else if let Some(Received::Message(heard)) = reader.push(ump) {
                successor.core.apply_universal(heard);
            }
        }
        for channel in MidiChannel::all() {
            assert_eq!(
                (
                    successor.core.role(channel),
                    successor.core.channel_notes().mode(channel)
                ),
                (
                    writer.core.role(channel),
                    writer.core.channel_notes().mode(channel)
                ),
                "channel index {}",
                channel.get()
            );
        }
        // What the writer is in, so that the comparison is of something.
        let role = |index| writer.core.role(MidiChannel::new(index).unwrap());
        assert_eq!(
            [role(2), role(9), role(10)],
            [Role::Melody, Role::Rhythm, Role::Rhythm]
        );
        let mono = |index| {
            let channel = MidiChannel::new(index).unwrap();
            writer.core.channel_notes().is_mono(channel)
        };
        assert_eq!([mono(0), mono(1)], [true, false]);
    }

    fn program_change(program: u8, bank: Option<U7>) -> ChannelVoice {
        ChannelVoice::ProgramChange {
            program: U7::new(program).unwrap(),
            bank: bank.map(|msb| Bank { msb, lsb: U7::MIN }),
        }
    }

    /// Channels 10 and 11.
    fn drum_channels() -> Set<MidiChannel> {
        [9, 10].into_iter().filter_map(MidiChannel::new).collect()
    }
}
