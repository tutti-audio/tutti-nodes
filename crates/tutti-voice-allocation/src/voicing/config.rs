//! What differs between instruments: [`VoiceConfig`] and what the receiver is built with for it.

use super::*;

/// How many voices sound for a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Steal {
    /// The note is dropped; nothing sounding is disturbed.
    Never,
    /// A sounding voice gives way, by [`Order`].
    By(Order),
}

/// The declared differences between instruments.
///
/// With `serde`, a field left out is that of [`VoiceConfig::default`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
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
pub(super) const CHANNELS_10_AND_11: Set<MidiChannel> =
    Set::from_bits(0b0000_0110_0000_0000).unwrap();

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

/// What a channel starts with: General MIDI 2's initial values, with a pitch wheel
/// that spans `bend_range`.
pub(super) fn initial_values(bend_range: Semitones) -> InitialValues {
    InitialValues {
        bend_range,
        ..INITIAL_VALUES
    }
}

/// What the receiver is built with for `rules`.
pub(super) fn receiver_config(rules: VoiceConfig) -> Config {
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
