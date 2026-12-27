//! What differs between instruments: [`VoiceConfig`] and what the receiver is built with for it.

use super::*;

/// How many notes a channel sounds at once.
///
/// See [`VoiceConfig::mono`] and [`VoiceConfig::legato`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Mode {
    /// As many as the polyphony allows.
    Poly,
    /// One note on each channel; a new key restarts the sound.
    ///
    /// M1 p.22 asks a Mono channel to play legato; this is for an instrument that chooses to
    /// restart. When the sounding key comes up while others are down, the most recent of those
    /// sounds again.
    Mono,
    /// One note on each channel; a new key while one is down moves the sound without restarting it.
    ///
    /// When the sounding key comes up while others are down, the sound moves back to the most
    /// recent of them.
    Legato,
}

/// What happens when a key is struck again while its earlier note still sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Retrigger {
    /// The earlier note's voices are released at once, even if a pedal kept them.
    Replace,
    /// The earlier note keeps sounding. Each Note Off then ends one note, the oldest first.
    Layer,
}

/// Which voice is stolen when all of them are busy.
///
/// A voice that is already released goes first, the quietest one first. A note never takes a
/// voice that it started itself.
///
/// See [`VoiceConfig::with_steal`] for an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Order {
    /// The voice started longest ago.
    Oldest,
    /// The voice started last.
    Newest,
    /// The voice with the lowest envelope level (the loudness curve of the note).
    Quietest,
    /// The voice of the highest key.
    HighestNote,
    /// The voice of the lowest key.
    LowestNote,
}

/// What happens to a new note when no voice is free.
///
/// See [`VoiceConfig::with_steal`] for an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Steal {
    /// The new note is dropped and nothing that sounds is touched.
    Never,
    /// A sounding voice is stolen, chosen by the [`Order`].
    By(Order),
}

/// Which of the released voices (those fading after their key came up) is stolen first.
///
/// See [`VoiceConfig::with_released_order`] for an example.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ReleasedOrder {
    /// The voice with the lowest envelope level.
    #[default]
    Quietest,
    /// The voice released longest ago, in the order the messages that released them came. The
    /// levels are not compared, so an instrument with no envelope of its own needs none.
    LongestAgo,
}

/// The settings in which one instrument differs from another.
///
/// Start from [`poly`](Self::poly), [`mono`](Self::mono) or [`legato`](Self::legato) and change
/// what you need with the `with_` methods. With the `serde` feature, a field missing from saved
/// data takes its value from [`VoiceConfig::default`].
///
/// # Examples
///
/// A drum machine of 16 voices that drops new notes when full:
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_voice_allocation::{Steal, VoiceConfig};
///
/// let rules = VoiceConfig::poly(NonZeroUsize::new(16).unwrap())
///     .with_steal(Steal::Never)
///     .with_exclusive_groups(true);
/// assert_eq!(rules.polyphony.get(), 16);
/// assert_eq!(rules.steal, Steal::Never);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct VoiceConfig {
    /// How each channel starts: poly, mono or legato.
    ///
    /// A Mono or Poly Mode On message (Control Change 126 and 127) changes a channel's mode. A
    /// channel that such a message makes monophonic plays legato, unless this is [`Mode::Mono`].
    pub mode: Mode,
    /// What a key struck again does.
    pub retrigger: Retrigger,
    /// The most voices that sound at once.
    pub polyphony: NonZeroUsize,
    /// What gives way when all voices are busy.
    pub steal: Steal,
    /// Which released voice gives way, when [`steal`](Self::steal) takes one: a released voice
    /// is taken before a sounding one.
    pub released_order: ReleasedOrder,
    /// Whether a voice with a [group](VoiceSpec::group) ends the others of that group.
    ///
    /// The General MIDI 2 drum groups on a Rhythm Channel work whatever this is
    /// ([`rhythm_channels`](Self::rhythm_channels)).
    pub exclusive_groups: bool,
    /// Whether Control Change 66 is the *sostenuto* pedal.
    ///
    /// It keeps the notes that sound when the pedal goes down, and no later ones.
    pub sostenuto: bool,
    /// Whether pressing the sustain pedal after a Note Off catches the fading voice.
    ///
    /// Pianos and similar sounds do this (General MIDI 2 section 3.3.7). It is off by default. A
    /// Rhythm Channel that ignores the sustain pedal never does it. Which voices are of such a
    /// sound is for your [`Patch`] to know.
    pub redamper: bool,
    /// How far a full pitch bend moves the pitch, until the channel sets its own.
    ///
    /// The channel does that with Registered Parameter 0.
    pub bend_range: Semitones,
    /// How far a full per-note pitch bend moves one note, until the channel sets its own.
    ///
    /// The channel does that with Registered Parameter 0/7. M2-104 section 7.4.13 gives no default.
    pub per_note_bend_range: Semitones,
    /// The Rhythm Channels, where each key is a different drum (General MIDI 2 section 2.4).
    ///
    /// On such a channel:
    ///
    /// - A Note Off is ignored, except for the keys that General MIDI 2 names for the channel's
    ///   drum set (section 2.8.1, [`tutti_general_midi::percussion`]).
    /// - A drum of an exclusive group (the hi-hats, the triangles) cuts the group's sounding notes
    ///   before it starts (section 2.8.1). A patch only names a [group](VoiceSpec::group) for
    ///   groups of its own.
    /// - The channel stays polyphonic: Mode 4 is for Melody Channels (section 2.5).
    /// - No tuning message moves a note (CA-025; GM2 sections 4.2, 4.3 and 4.7).
    /// - With [`recommended_ignores`](Self::recommended_ignores), more is ignored.
    ///
    /// A Program Change with Bank 78H or 79H switches a
    /// [switchable channel](Self::switchable_channels) between Rhythm and Melody, and a
    /// [`VoiceCommand::Role`] tells you. General MIDI System On makes Channel 10 the only Rhythm
    /// Channel (section 4.9), and System Off returns to these channels.
    pub rhythm_channels: Set<MidiChannel>,
    /// The channels that a Program Change can switch between Rhythm and Melody.
    ///
    /// These are Channels 10 and 11 unless you say otherwise (General MIDI 2 section 3.3.1). Any
    /// other channel keeps the role its mode gives it.
    pub switchable_channels: Set<MidiChannel>,
    /// Whether Rhythm Channels also ignore what General MIDI 2 recommends they ignore.
    ///
    /// That is the sustain, sostenuto and soft pedals, portamento, the sound controllers,
    /// modulation, pitch bend, channel pressure, and Registered Parameters 0, 1, 2 and 5 (sections
    /// 3.3, 3.4, 3.6 and 3.7). It is on by default. The soft pedal and the sound controllers are
    /// yours to apply, so ask [`VoiceAllocator::ignores`] first.
    pub recommended_ignores: bool,
    /// How many tuning banks and programs the allocator can store (MIDI Tuning Standard).
    pub tuning: Capacity,
    /// The device number of this instrument.
    ///
    /// A request for a tuning dump names it, and the reply carries it. Give your
    /// [`Reader`](tutti_universal_sysex::universal::Reader) the same one.
    pub device: DeviceId,
}

impl VoiceConfig {
    /// The polyphony of [`default`](Self::default), [`mono`](Self::mono) and
    /// [`legato`](Self::legato): 8, enough for the layers of one note.
    pub const DEFAULT_POLYPHONY: NonZeroUsize = NonZeroUsize::new(8).unwrap();

    /// Creates the settings of an instrument that plays up to `polyphony` voices.
    ///
    /// A key struck again replaces its voice, and the oldest voice is stolen when all are busy.
    /// There are no exclusive groups, Control Change 66 is the sostenuto, a full pitch bend spans 2
    /// semitones and a full per-note bend 48.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_voice_allocation::{Mode, Order, Steal, VoiceConfig};
    ///
    /// let rules = VoiceConfig::poly(NonZeroUsize::new(32).unwrap());
    /// assert_eq!((rules.mode, rules.steal), (Mode::Poly, Steal::By(Order::Oldest)));
    /// ```
    #[must_use]
    pub const fn poly(polyphony: NonZeroUsize) -> Self {
        Self {
            mode: Mode::Poly,
            retrigger: Retrigger::Replace,
            polyphony,
            steal: Steal::By(Order::Oldest),
            released_order: ReleasedOrder::Quietest,
            exclusive_groups: false,
            sostenuto: true,
            redamper: false,
            bend_range: ChannelSettings::DEFAULT.pitch_bend_sensitivity(),
            per_note_bend_range: ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity(),
            rhythm_channels: Set::EMPTY,
            switchable_channels: Level2::new().switchable_channels,
            recommended_ignores: true,
            tuning: Capacity::DEFAULT,
            device: DeviceId::DEFAULT,
        }
    }

    /// Creates the settings of a one-note synthesizer: [`poly`](Self::poly) in [`Mode::Mono`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Mode, VoiceConfig};
    ///
    /// assert_eq!(VoiceConfig::mono().mode, Mode::Mono);
    /// assert_eq!(VoiceConfig::mono().polyphony, VoiceConfig::DEFAULT_POLYPHONY);
    /// ```
    #[must_use]
    pub const fn mono() -> Self {
        Self::poly(Self::DEFAULT_POLYPHONY).with_mode(Mode::Mono)
    }

    /// Creates the settings of a one-note synthesizer that slurs: [`poly`](Self::poly) in
    /// [`Mode::Legato`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Mode, VoiceConfig};
    ///
    /// assert_eq!(VoiceConfig::legato().mode, Mode::Legato);
    /// ```
    #[must_use]
    pub const fn legato() -> Self {
        Self::poly(Self::DEFAULT_POLYPHONY).with_mode(Mode::Legato)
    }

    /// Returns these settings with `mode`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Mode, VoiceConfig};
    ///
    /// let rules = VoiceConfig::default().with_mode(Mode::Legato);
    /// assert_eq!(rules.mode, Mode::Legato);
    /// ```
    #[must_use]
    pub const fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Returns these settings with `retrigger`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Retrigger, VoiceConfig};
    ///
    /// let rules = VoiceConfig::default().with_retrigger(Retrigger::Layer);
    /// assert_eq!(rules.retrigger, Retrigger::Layer);
    /// ```
    #[must_use]
    pub const fn with_retrigger(mut self, retrigger: Retrigger) -> Self {
        self.retrigger = retrigger;
        self
    }

    /// Returns these settings with `polyphony` voices.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// let rules = VoiceConfig::mono().with_polyphony(NonZeroUsize::new(2).unwrap());
    /// assert_eq!(rules.polyphony.get(), 2);
    /// ```
    #[must_use]
    pub const fn with_polyphony(mut self, polyphony: NonZeroUsize) -> Self {
        self.polyphony = polyphony;
        self
    }

    /// Returns these settings with `steal`.
    ///
    /// # Examples
    ///
    /// One voice, and a second note that is dropped:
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
    /// let rules = VoiceConfig::poly(NonZeroUsize::MIN).with_steal(Steal::Never);
    /// let mut allocator = VoiceAllocator::new(rules);
    /// let channel = MidiChannel::MIN;
    /// assert_eq!(allocator.receive(channel, on(60), &One, |_| None).len(), 1);
    ///
    /// // The first voice still sounds, so there is no room for another.
    /// let level = |_| Some(tutti_units::Amplitude::UNITY);
    /// assert!(allocator.receive(channel, on(64), &One, level).is_empty());
    /// ```
    #[must_use]
    pub const fn with_steal(mut self, steal: Steal) -> Self {
        self.steal = steal;
        self
    }

    /// Returns these settings with `released_order` choosing among released voices.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_voice_allocation::{ReleasedOrder, VoiceConfig};
    ///
    /// let rules = VoiceConfig::poly(NonZeroUsize::new(4).unwrap());
    /// assert_eq!(rules.released_order, ReleasedOrder::Quietest);
    /// let by_age = rules.with_released_order(ReleasedOrder::LongestAgo);
    /// assert_eq!(by_age.released_order, ReleasedOrder::LongestAgo);
    /// ```
    #[must_use]
    pub const fn with_released_order(mut self, released_order: ReleasedOrder) -> Self {
        self.released_order = released_order;
        self
    }

    /// Returns these settings with exclusive groups on or off.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// assert!(VoiceConfig::default().with_exclusive_groups(true).exclusive_groups);
    /// ```
    #[must_use]
    pub const fn with_exclusive_groups(mut self, on: bool) -> Self {
        self.exclusive_groups = on;
        self
    }

    /// Returns these settings with re-damper on or off (see [`redamper`](Self::redamper)).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// assert!(VoiceConfig::default().with_redamper(true).redamper);
    /// ```
    #[must_use]
    pub const fn with_redamper(mut self, on: bool) -> Self {
        self.redamper = on;
        self
    }

    /// Returns these settings with the sostenuto pedal on or off.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// assert!(!VoiceConfig::default().with_sostenuto(false).sostenuto);
    /// ```
    #[must_use]
    pub const fn with_sostenuto(mut self, on: bool) -> Self {
        self.sostenuto = on;
        self
    }

    /// Returns these settings with a full pitch bend that spans `range`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_units::Semitones;
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// let rules = VoiceConfig::default().with_bend_range(Semitones::new(12.0));
    /// assert_eq!(rules.bend_range, Semitones::new(12.0));
    /// ```
    ///
    /// See [`VoiceAllocator::channel_pitch`] for the effect on a note.
    #[must_use]
    pub const fn with_bend_range(mut self, range: Semitones) -> Self {
        self.bend_range = range;
        self
    }

    /// Returns these settings with a full per-note pitch bend that spans `range`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_units::Semitones;
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// let rules = VoiceConfig::default().with_per_note_bend_range(Semitones::new(24.0));
    /// assert_eq!(rules.per_note_bend_range, Semitones::new(24.0));
    /// ```
    #[must_use]
    pub const fn with_per_note_bend_range(mut self, range: Semitones) -> Self {
        self.per_note_bend_range = range;
        self
    }

    /// Returns these settings with `channels` as the Rhythm Channels.
    ///
    /// See [`rhythm_channels`](Self::rhythm_channels).
    ///
    /// # Examples
    ///
    /// Channel 10 plays drums:
    ///
    /// ```
    /// use tutti_midi_set::Set;
    /// use tutti_midi1::MidiChannel;
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// // Channels count from 0 here, so channel 10 is number 9.
    /// let drums: Set<MidiChannel> = MidiChannel::new(9).into_iter().collect();
    /// let rules = VoiceConfig::default().with_rhythm_channels(drums);
    /// assert_eq!(rules.rhythm_channels, drums);
    /// ```
    #[must_use]
    pub const fn with_rhythm_channels(mut self, channels: Set<MidiChannel>) -> Self {
        self.rhythm_channels = channels;
        self
    }

    /// Returns these settings with `channels` switchable between Rhythm and Melody.
    ///
    /// See [`switchable_channels`](Self::switchable_channels).
    ///
    /// # Examples
    ///
    /// No channel can be switched:
    ///
    /// ```
    /// use tutti_midi_set::Set;
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// let rules = VoiceConfig::default().with_switchable_channels(Set::EMPTY);
    /// assert_eq!(rules.switchable_channels, Set::EMPTY);
    /// ```
    #[must_use]
    pub const fn with_switchable_channels(mut self, channels: Set<MidiChannel>) -> Self {
        self.switchable_channels = channels;
        self
    }

    /// Returns these settings for the device numbered `device`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{DeviceId, VoiceConfig};
    ///
    /// let device = DeviceId::new(3).unwrap();
    /// assert_eq!(VoiceConfig::default().with_device(device).device, device);
    /// ```
    #[must_use]
    pub const fn with_device(mut self, device: DeviceId) -> Self {
        self.device = device;
        self
    }

    /// Returns these settings with [`recommended_ignores`](Self::recommended_ignores) on or off.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// assert!(!VoiceConfig::default().with_recommended_ignores(false).recommended_ignores);
    /// ```
    #[must_use]
    pub const fn with_recommended_ignores(mut self, on: bool) -> Self {
        self.recommended_ignores = on;
        self
    }
}

impl VoiceConfig {
    /// Returns these settings with room for `capacity` tuning banks and programs.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Capacity, Count, VoiceConfig};
    ///
    /// let capacity = Capacity::new(Count::new(2).unwrap(), Count::new(16).unwrap());
    /// assert_eq!(VoiceConfig::default().with_tuning_capacity(capacity).tuning, capacity);
    /// ```
    #[must_use]
    pub const fn with_tuning_capacity(mut self, capacity: Capacity) -> Self {
        self.tuning = capacity;
        self
    }
}

impl Default for VoiceConfig {
    /// [`VoiceConfig::poly`] with [`DEFAULT_POLYPHONY`](VoiceConfig::DEFAULT_POLYPHONY) voices.
    fn default() -> Self {
        Self::poly(Self::DEFAULT_POLYPHONY)
    }
}

/// What a channel starts with: General MIDI 2's initial values, with a pitch wheel
/// that spans `bend_range`.
pub(super) fn initial_values(bend_range: Semitones) -> ChannelSettings {
    INITIAL_VALUES.with_pitch_bend_sensitivity(bend_range)
}

impl VoiceConfig {
    /// Returns the modes of an instrument with these rules: General MIDI 2's rules act from
    /// power-up, and it starts with settings of its own, such as
    /// [`bend_range`](Self::bend_range). The allocator's receiver is built with them.
    ///
    /// Give them to what has to know what the instrument behind it does, such as a clip player.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_voice_allocation::{Modes, VoiceConfig};
    ///
    /// // A General MIDI System On is acted on, and GM System Off returns to the device's own
    /// // start.
    /// let modes = VoiceConfig::default().modes();
    /// assert!(matches!(modes, Modes::GeneralMidiWithOwnStart(..)));
    /// ```
    #[must_use]
    pub fn modes(&self) -> Modes {
        Modes::GeneralMidiWithOwnStart(
            InitializedMode {
                initial_values: initial_values(self.bend_range),
                mono: self.mode != Mode::Poly,
                rhythm_channels: self.rhythm_channels,
            },
            GeneralMidi::Level2(
                Level2::new()
                    .with_switchable_channels(self.switchable_channels)
                    .with_recommended_ignores(self.recommended_ignores),
            ),
        )
    }
}

/// What the receiver is built with for `rules`.
pub(super) fn receiver_config(rules: VoiceConfig) -> Config {
    // Room for the voices and for one key of each note number; what is past it is counted.
    let notes = rules.polyphony.saturating_add(KEYS);
    Config::new(notes, rules.per_note_bend_range, rules.tuning)
        .with_mono_overlap(if rules.mode == Mode::Mono {
            Overlap::Retrigger
        } else {
            Overlap::Legato
        })
        .with_sostenuto(rules.sostenuto)
        .with_redamper(rules.redamper)
        .with_device(rules.device)
        // An instrument of its own reads them: SoundFont's generators are set by NRPN.
        .with_nrpn()
        .with_modes(rules.modes())
}
