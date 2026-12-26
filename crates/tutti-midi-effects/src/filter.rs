//! [`MidiFilter`].

use tutti_midi_set::{Set, Slot};
use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Group, Message};

use crate::effect::NoteEffect;
use crate::ledger::NoteMap;

/// Keeps the messages that a [`Pass`] names and drops the rest.
///
/// This is a [`NoteEffect`] whose settings are a [`Pass`]. A keyboard split is two filters on one
/// input, each with its own keys.
///
/// # Notes
///
/// A note is filtered with its per-note messages, by what the filter kept when it started: a filter
/// that changes while a note sounds still passes its Note Off.
///
/// A dropped note takes a place in the [`NoteLedger`](crate::NoteLedger) until its Note Off, and is
/// counted in [`Counts::dropped_notes`](crate::Counts::dropped_notes). Utility and UMP Stream
/// messages have no Group and always pass.
///
/// # Examples
///
/// The right hand of a split, from middle C (note 60) up:
///
/// ```
/// use tutti_midi_effects::{MidiFilter, Pass};
/// use tutti_midi1::channel_voice::NoteNumber;
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let right = Pass { low: NoteNumber::new(60).unwrap(), ..Pass::default() };
/// let mut filter = MidiFilter::new(64, right);
/// let mut out = Vec::new();
/// for packet in [on(48), on(64)] {
///     filter.receive(packet, |packet| {
///         out.push(packet);
///         true
///     });
/// }
/// assert_eq!(out, [on(64)]);
/// ```
pub type MidiFilter = NoteEffect<Pass>;

/// A kind of message that a [`Pass`] keeps or drops.
///
/// A kind goes by the message that carries it. In MIDI 1.0 a registered parameter is sent as
/// Control Changes, so it counts as [`Control`](Self::Control).
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{Kind, Pass, Set};
///
/// let notes_only = Pass { kinds: [Kind::Note].into_iter().collect::<Set<Kind>>(), ..Pass::default() };
/// assert!(notes_only.kinds.contains(Kind::Note));
/// assert!(!notes_only.kinds.contains(Kind::PitchBend));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Kind {
    /// Note On and Note Off, with every per-note message of a note.
    Note,
    /// Polyphonic Pressure.
    PolyPressure,
    /// The per-note controllers, Per-Note Pitch Bend and Per-Note Management.
    PerNote,
    /// Control Change, the channel mode messages among them.
    Control,
    /// Program Change.
    Program,
    /// Channel Pressure.
    ChannelPressure,
    /// Pitch Bend.
    PitchBend,
    /// The MIDI 2.0 Registered and Assignable Controllers, relative ones among them.
    Parameter,
    /// System Common and System Real Time.
    System,
    /// System Exclusive (7 and 8) and Mixed Data Set.
    Data,
    /// Flex Data.
    Flex,
}

impl Kind {
    /// Every kind, in the order of its position in a [`Set`].
    const ALL: [Self; 11] = [
        Self::Note,
        Self::PolyPressure,
        Self::PerNote,
        Self::Control,
        Self::Program,
        Self::ChannelPressure,
        Self::PitchBend,
        Self::Parameter,
        Self::System,
        Self::Data,
        Self::Flex,
    ];

    /// The kind of `message`, or `None` for one that has no Group.
    fn of(message: &Message) -> Option<Self> {
        use channel_voice::Message as One;
        Some(match message {
            Message::Midi1ChannelVoice(_, voice) => match voice {
                One::NoteOn { .. } | One::NoteOff { .. } => Self::Note,
                One::PolyphonicKeyPressure { .. } => Self::PolyPressure,
                One::ControlChange { .. } => Self::Control,
                One::ProgramChange(_) => Self::Program,
                One::ChannelPressure(_) => Self::ChannelPressure,
                One::PitchBend(_) => Self::PitchBend,
            },
            Message::Midi2ChannelVoice(_, voice) => match voice {
                ChannelVoice::NoteOn { .. } | ChannelVoice::NoteOff { .. } => Self::Note,
                ChannelVoice::PolyPressure { .. } => Self::PolyPressure,
                ChannelVoice::RegisteredPerNoteController { .. }
                | ChannelVoice::AssignablePerNoteController { .. }
                | ChannelVoice::PerNotePitchBend { .. }
                | ChannelVoice::PerNoteManagement { .. } => Self::PerNote,
                ChannelVoice::ControlChange { .. } => Self::Control,
                ChannelVoice::ProgramChange { .. } => Self::Program,
                ChannelVoice::ChannelPressure(_) => Self::ChannelPressure,
                ChannelVoice::PitchBend(_) => Self::PitchBend,
                ChannelVoice::RegisteredController { .. }
                | ChannelVoice::AssignableController { .. }
                | ChannelVoice::RelativeRegisteredController { .. }
                | ChannelVoice::RelativeAssignableController { .. } => Self::Parameter,
            },
            Message::System(..) => Self::System,
            Message::SysEx7(..) | Message::SysEx8(..) | Message::MixedDataSet(..) => Self::Data,
            Message::FlexData(..) => Self::Flex,
            Message::Utility(_) | Message::Stream(_) => return None,
        })
    }
}

impl Slot for Kind {
    type Bits = u16;

    const SLOTS: u16 = (1 << Self::ALL.len()) - 1;

    fn position(self) -> u8 {
        self as u8
    }

    fn from_position(position: u8) -> Option<Self> {
        Self::ALL.get(usize::from(position)).copied()
    }
}

/// What a [`MidiFilter`] keeps, its settings. The default keeps everything.
///
/// See [`MidiFilter`] for an example.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Pass {
    /// The Groups kept.
    pub groups: Set<Group>,
    /// The channels kept, in every Group kept.
    pub channels: Set<MidiChannel>,
    /// The kinds of message kept.
    pub kinds: Set<Kind>,
    /// The lowest note number kept.
    pub low: NoteNumber,
    /// The highest note number kept. Below [`low`](Self::low), no note is.
    pub high: NoteNumber,
}

impl Default for Pass {
    fn default() -> Self {
        Self {
            groups: Set::masked(u16::MAX),
            channels: Set::masked(u16::MAX),
            kinds: Set::masked(u16::MAX),
            // Every seven-bit number is a note number.
            low: NoteNumber::from(tutti_midi1::U7::MIN),
            high: NoteNumber::from(tutti_midi1::U7::MAX),
        }
    }
}

impl NoteMap for Pass {
    fn address(&self, from: Address) -> Option<Address> {
        (self.groups.contains(from.group) && self.channels.contains(from.channel)).then_some(from)
    }

    fn note(&self, _: Address, note: NoteNumber) -> Option<NoteNumber> {
        (self.kinds.contains(Kind::Note) && (self.low..=self.high).contains(&note)).then_some(note)
    }

    fn keeps(&self, message: &Message) -> bool {
        let Some(kind) = Kind::of(message) else {
            return true;
        };
        match message {
            // Its Group and channel are asked of `address`, and a note of `note`, so that one
            // that is dropped is known to the ledger.
            Message::Midi1ChannelVoice(..) | Message::Midi2ChannelVoice(..) => {
                kind == Kind::Note || self.kinds.contains(kind)
            }
            _ => {
                self.kinds.contains(kind)
                    && message_group(message).is_some_and(|g| self.groups.contains(g))
            }
        }
    }
}

/// The Group of a message that is not a channel voice message and has one.
fn message_group(message: &Message) -> Option<Group> {
    match *message {
        Message::System(group, _)
        | Message::SysEx7(group, _)
        | Message::SysEx8(group, _)
        | Message::MixedDataSet(group, _)
        | Message::FlexData(group, _) => Some(group),
        _ => None,
    }
}
