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
//! Reading order: [`VoiceConfig`] (the declared differences, in `config`), [`VoiceCommand`]
//! (what comes out, in `command`), then `VoiceAllocator::receive` here, which carries each
//! of the receiver's events out through `poly`, `mono` and `release`. `channels`, `zones`,
//! `tuning`, `silence` and `chase` hold what else an instrument asks or tells the core.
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
//! The core reads no clock and keeps no time. An
//! [`InputReader`](crate::InputReader) judges the silence after Active Sensing,
//! and the caller then calls [`VoiceAllocator::turn_voices_off`].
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
use tutti_midi1::channel_voice;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::receiver::{self as channel_notes, Overlap};
use tutti_midi1::{MidiChannel, U7};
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

mod channels;
mod chase;
mod command;
mod config;
mod mono;
mod poly;
mod release;
mod silence;
#[cfg(test)]
mod tests;
mod tuning;
mod zones;

pub use command::{Glide, Patch, Response, Strike, VoiceCommand, VoiceId, VoiceSpec};
use config::receiver_config;
pub use config::{Mode, Order, ReleasedOrder, Retrigger, Steal, VoiceConfig};

const CHANNELS: usize = 16;

/// The most voices one note may start. A patch that asks for more is cut short.
const MAX_SPECS: usize = 32;

/// The Note Numbers of one channel.
const KEYS: usize = 128;

/// What the receiver says of the channel and of the notes, under the tuning.
type Heard = universal_receiver::Event<NoteId>;

/// A strike with a sound, as the channel note receiver reports it.
type Struck = channel_notes::Note<NoteId, NoteData>;

impl From<VoiceId> for u64 {
    fn from(id: VoiceId) -> Self {
        id.get()
    }
}

/// The instrument's answer to "does this voice still sound, and how loud":
/// its envelope level, `None` for a voice it no longer has.
type Levels<'a> = &'a dyn Fn(VoiceId) -> Option<Amplitude>;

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
    /// Which release of the allocator's let it go, counted up from 1, or `None` while it is
    /// not released.
    release_number: Option<u64>,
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

/// Decides which voices to start, release and move for each MIDI message.
///
/// It reads one channel message at a time and returns [`VoiceCommand`]s. It makes no sound and
/// keeps no voices: you keep them, and carry out the commands. If you would rather have the
/// voices kept for you, use [`VoiceTable`](crate::VoiceTable).
///
/// One allocator serves the 16 channels of one Group (M2-104 section 2.1.2). After it is created
/// it never allocates. The type parameter `L` is the rules of its MPE zones, which is MPE 1.1
/// unless you choose otherwise.
///
/// # Examples
///
/// A key goes down and comes up again:
///
/// ```
/// # use core::num::NonZeroUsize;
/// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, Velocity};
/// # use tutti_voice_allocation::*;
/// # struct One;
/// # impl Patch for One {
/// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
/// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
/// #     }
/// # }
/// # let note = |key| NoteNumber::new(key).unwrap();
/// # let on = |key| ChannelVoice::note_on(note(key), Velocity::CENTER);
/// # let off = |key| ChannelVoice::note_off(note(key), Velocity::CENTER);
/// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
/// let channel = MidiChannel::MIN;
///
/// // No voice sounds yet, so the closure has nothing to report.
/// let commands = allocator.receive(channel, on(60), &One, |_| None);
/// let [VoiceCommand::Start { id, .. }] = *commands else { unreachable!() };
///
/// // The key comes up, and the same voice is released.
/// let level = |_| Some(tutti_units::Amplitude::UNITY);
/// let commands = allocator.receive(channel, off(60), &One, level);
/// assert!(matches!(*commands, [VoiceCommand::Release { id: released, .. }] if released == id));
/// ```
#[derive(Debug)]
pub struct VoiceAllocator<L = Zones> {
    rules: VoiceConfig,
    /// Which notes sound, and how each moves, what each channel has been told
    /// and is, the per-note controllers, the tuning programs and the Master
    /// settings, each note known by its strike's id.
    receiver: Receiver<NoteId, L>,
    /// What the last message [`receive`](Self::receive) read reaches.
    scope: Option<Scope>,
    /// What the receiver said of the message being read.
    received: Vec<Event<NoteId>>,
    /// Sorted by id: voices are appended as they start.
    notes: Vec<Note>,
    next: u64,
    strike: u64,
    /// How many releases there have been.
    releases: u64,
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
            received: Vec::with_capacity(self.received.capacity()),
            notes,
            next: self.next,
            strike: self.strike,
            releases: self.releases,
            minted: self.minted,
            retired: Vec::with_capacity(self.retired.capacity()),
            strike_note: self.strike_note,
            out: Vec::with_capacity(self.out.capacity()),
        }
    }
}

impl VoiceAllocator {
    /// Creates an allocator for `rules`, with no MPE zone.
    ///
    /// This allocates its tables. [`receive`](Self::receive) never allocates.
    ///
    /// See [`VoiceAllocator`] for an example.
    #[must_use]
    pub fn new(rules: VoiceConfig) -> Self {
        Self::with_layout(rules, None)
    }

    /// Returns the most packets that [`chase`](Self::chase) writes.
    ///
    /// `tuning` is the [`VoiceConfig::tuning`] of the allocator. Use it to size a queue.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Capacity, VoiceAllocator};
    ///
    /// let room = VoiceAllocator::chase_messages(Capacity::DEFAULT);
    /// assert!(room > 0);
    /// ```
    #[must_use]
    pub const fn chase_messages(tuning: Capacity) -> usize {
        Receiver::<NoteId, Zones>::chase_messages(tuning)
    }
}

impl<L: Layout> VoiceAllocator<L> {
    /// Creates an allocator for `rules` whose MPE zones start as `layout`.
    ///
    /// A *zone* is MPE's set of channels that one controller uses, one channel for each note. Use
    /// this for zones that follow other rules than MPE 1.1, such as those of the MIDI-CI MPE
    /// Profile, or for an instrument that is in MPE mode from power-up (M1-100 section 2.2.2).
    /// [`reset`](Self::reset) returns to these zones. This allocates; [`receive`](Self::receive)
    /// does not.
    ///
    /// # Examples
    ///
    /// A Lower Zone with three member channels:
    ///
    /// ```
    /// use tutti_mpe::zone::{Configuration, Kind, MemberCount};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig, Zones};
    ///
    /// let count = MemberCount::new(3).unwrap();
    /// let zones = Zones::from_zone(Configuration::new(Kind::Lower, count).into());
    /// let allocator = VoiceAllocator::with_layout(VoiceConfig::default(), Some(zones));
    /// assert_eq!(allocator.layout(), Some(&zones));
    /// ```
    #[must_use]
    pub fn with_layout(rules: VoiceConfig, layout: Option<L>) -> Self {
        let polyphony = rules.polyphony.get();
        let config = receiver_config(rules);
        // The core serves one Group, and gives the receiver its messages alone.
        let receiver = Receiver::new(Group::MIN, config).with_initialized_layout(layout);
        Self {
            receiver,
            scope: None,
            received: Vec::with_capacity(Receiver::<NoteId, L>::max_events(&config)),
            notes: Vec::with_capacity(polyphony + 1),
            // A change of a whole zone says each voice's pitch from its Member
            // and Manager Channels, its pressure and its third dimension, and
            // each channel's pitch.
            out: Vec::with_capacity(5 * polyphony + 3 * CHANNELS + MAX_SPECS * (2 + NOTE_CONTROLS)),
            rules,
            next: 1,
            strike: 0,
            releases: 0,
            minted: NoteId::FIRST_MINTED,
            retired: Vec::with_capacity(2 * polyphony + MAX_SPECS + 2),
            strike_note: NoteId::default(),
        }
    }

    /// Returns the allocator to its power-up condition.
    ///
    /// Every note, pedal, controller, pitch bend and per-note controller is forgotten, the Master
    /// Volume, Balance and Tuning return to their defaults. The
    /// MPE zones return to those given to [`with_layout`](Self::with_layout). The stored tuning
    /// programs are kept, and voice ids are not reused.
    ///
    /// No command is returned. Silence your voices and return their pitch to the centre yourself.
    pub fn reset(&mut self) {
        self.notes.clear();
        self.receiver.reset();
        self.scope = None;
    }

    /// Forgets every note, pedal and key that is down, and keeps the controllers.
    ///
    /// Pitch bend, sensitivity, modulation and per-note values survive, because they are settings
    /// of the channel. No command is returned: end your voices yourself.
    pub fn forget_notes(&mut self) {
        self.notes.clear();
        self.receiver.forget_notes();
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

    /// The number of a new release: its place in the order of releases.
    fn take_release_number(&mut self) -> u64 {
        self.releases += 1;
        self.releases
    }

    fn push(&mut self, c: VoiceCommand) {
        debug_assert!(self.out.len() < self.out.capacity(), "command buffer full");
        if self.out.len() < self.out.capacity() {
            self.out.push(c);
        }
    }

    /// Reads one channel message and returns what your instrument must do.
    ///
    /// `patch` says which voices a note starts. `level` says how loud a voice is now, or `None`
    /// once it has ended. It is only asked on a Note On or Note Off, so a command may name a voice
    /// that has ended since the last note. Ignore it. The returned slice is valid until the next
    /// call.
    ///
    /// A Note On with velocity 0 is still a Note On, at velocity 1 (M2-104 section 7.4.2). In MIDI
    /// 1.0 it means Note Off; [`translate`](Self::translate) reads it that way.
    ///
    /// # Registered parameters
    ///
    /// A *registered parameter* is a numbered setting that MIDI defines. A Registered Controller
    /// sets the channel's pitch bend range (parameter 0), fine and coarse tuning (1 and 2), tuning
    /// program and bank (3 and 4) and modulation depth range (5).
    ///
    /// A Relative Registered Controller (M2-104 section 7.4.8) adds a signed step to one of these.
    /// The sum stops at the ends of the 32-bit word, a case the specification leaves open. Other
    /// parameters and relative Assignable Controllers are ignored. Data Increment and Decrement
    /// (Control Change 96 and 97) are read by [`translate`](Self::translate), not here.
    ///
    /// # Examples
    ///
    /// With Portamento on, a second note slides from the first:
    ///
    /// ```
    /// # use core::num::NonZeroUsize;
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # let note = |key| NoteNumber::new(key).unwrap();
    /// # let on = |key| ChannelVoice::note_on(note(key), Velocity::CENTER);
    /// # let off = |key| ChannelVoice::note_off(note(key), Velocity::CENTER);
    /// use tutti_midi1::control_change::ControllerNumber;
    /// use tutti_ump::midi2::ControlValue;
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let channel = MidiChannel::MIN;
    /// let level = |_| Some(tutti_units::Amplitude::UNITY);
    ///
    /// // Control Change 65 switches Portamento on.
    /// let portamento = ChannelVoice::control_change(ControllerNumber::new(65).unwrap(), ControlValue::MAX);
    /// allocator.receive(channel, portamento, &One, level);
    ///
    /// allocator.receive(channel, on(60), &One, level);
    /// let commands = allocator.receive(channel, on(72), &One, level);
    /// let glide = commands.iter().find_map(|command| match command {
    ///     VoiceCommand::Start { glide, .. } => *glide,
    ///     _ => None,
    /// });
    /// assert_eq!(glide.map(|glide| glide.from), Some(note(60)));
    /// ```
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
}
