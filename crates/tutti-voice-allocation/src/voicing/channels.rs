//! What the receiver says of a channel and of a voice.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Returns whether `channel` is a Melody or a Rhythm Channel now.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_set::Set;
    /// use tutti_midi1::MidiChannel;
    /// use tutti_voice_allocation::{Role, VoiceAllocator, VoiceConfig};
    ///
    /// let drums = MidiChannel::new(9).unwrap(); // Channel 10
    /// let channels: Set<MidiChannel> = [drums].into_iter().collect();
    /// let allocator = VoiceAllocator::new(VoiceConfig::default().with_rhythm_channels(channels));
    ///
    /// assert_eq!(allocator.role(drums), Role::Rhythm);
    /// assert_eq!(allocator.role(MidiChannel::MIN), Role::Melody);
    /// ```
    #[must_use]
    pub fn role(&self, channel: MidiChannel) -> Role {
        self.receiver.general_midi().role(channel)
    }

    /// Returns the bank and program that `channel` plays.
    ///
    /// A *program* is which sound, such as a piano or an organ. Before any Program Change it is
    /// program 0 of the bank of the channel's role. A Bank Select (Control Change 0 and 32) takes
    /// effect with the next Program Change. A Program Change releases no sounding note (General
    /// MIDI 2 sections 3.2 and 3.3.1).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, U7};
    /// use tutti_ump::midi2::ChannelVoice;
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let organ = U7::new(19).unwrap();
    /// let change = ChannelVoice::ProgramChange { program: organ, bank: None };
    /// allocator.receive(MidiChannel::MIN, change, &One, |_| None);
    /// assert_eq!(allocator.program(MidiChannel::MIN).number, organ);
    /// ```
    #[must_use]
    pub fn program(&self, channel: MidiChannel) -> Program {
        self.receiver.general_midi().program(channel)
    }

    /// Returns the reverb's type and time, as set by Global Parameter Control.
    ///
    /// Apply them to your own reverb (General MIDI 2 section 4.4).
    #[must_use]
    pub fn reverb(&self) -> reverb::Parameters {
        self.receiver.general_midi().reverb()
    }

    /// Returns the chorus's settings, as set by Global Parameter Control.
    ///
    /// Apply them to your own chorus (General MIDI 2 section 4.5).
    #[must_use]
    pub fn chorus(&self) -> chorus::Parameters {
        self.receiver.general_midi().chorus()
    }

    /// Returns what the channel pressure and one other controller of `channel` are sent to.
    ///
    /// A device can ask that they move the pitch, filter, loudness or vibrato (Controller
    /// Destination Setting, General MIDI 2 section 4.6), with where the controller is now. A Rhythm
    /// Channel that ignores it has nothing. The pitch part is already in
    /// [`channel_pitch`](Self::channel_pitch); the filter, amplitude and LFO (slow wobble) ranges
    /// are yours to apply.
    ///
    /// # Examples
    ///
    /// Nothing is routed until a message asks for it:
    ///
    /// ```
    /// use tutti_midi1::MidiChannel;
    /// use tutti_voice_allocation::{Routing, VoiceAllocator, VoiceConfig};
    ///
    /// let allocator = VoiceAllocator::new(VoiceConfig::default());
    /// assert_eq!(allocator.controller_destinations(MidiChannel::MIN), Routing::default());
    /// ```
    #[must_use]
    pub fn controller_destinations(&self, channel: MidiChannel) -> Routing {
        self.universal().controller_destinations(channel)
    }

    /// Returns what Key-Based Instrument Control set for `key` of `channel`.
    ///
    /// This message changes one drum's volume, pan and so on (General MIDI 2 section 4.8). The
    /// result is [`Controls::PRESET`] where nothing was set, and on a Melody Channel.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// use tutti_voice_allocation::{Controls, VoiceAllocator, VoiceConfig};
    ///
    /// let allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let snare = NoteNumber::new(38).unwrap();
    /// assert_eq!(allocator.key_controls(MidiChannel::MIN, snare), Controls::PRESET);
    /// ```
    #[must_use]
    pub fn key_controls(&self, channel: MidiChannel, key: NoteNumber) -> Controls {
        self.receiver.general_midi().key_controls(channel, key)
    }

    /// Returns where `key` of the Rhythm Channel `channel` sits between left and right.
    ///
    /// It is the pan that Key-Based Instrument Control gave the key, or else the drum set's own. It
    /// is `None` on a Melody Channel, and for a key that sounds nothing and was given none (General
    /// MIDI 2 sections 3.3.5 and 4.8).
    ///
    /// # Examples
    ///
    /// A Melody Channel has no pan for each key:
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
    ///
    /// let allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let key = NoteNumber::new(38).unwrap();
    /// assert_eq!(allocator.key_pan(MidiChannel::MIN, key), None);
    /// ```
    #[must_use]
    pub fn key_pan(&self, channel: MidiChannel, key: NoteNumber) -> Option<U7> {
        self.receiver.general_midi().key_pan(channel, key)
    }

    /// Returns whether `channel` is a Rhythm Channel that does not respond to `message`.
    ///
    /// [`receive`](Self::receive) already drops these. Ask here before you apply a message that the
    /// allocator does not keep, such as the soft pedal or a sound controller (Control Change 67 and
    /// 71 to 78). See [`VoiceConfig::recommended_ignores`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_set::Set;
    /// use tutti_midi1::{MidiChannel, control_change::ControllerNumber};
    /// use tutti_ump::midi2::{ChannelVoice, ControlValue};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
    ///
    /// let drums = MidiChannel::new(9).unwrap();
    /// let channels: Set<MidiChannel> = [drums].into_iter().collect();
    /// let allocator = VoiceAllocator::new(VoiceConfig::default().with_rhythm_channels(channels));
    ///
    /// let soft_pedal = ChannelVoice::control_change(ControllerNumber::new(67).unwrap(), ControlValue::MAX);
    /// assert!(allocator.ignores(drums, &soft_pedal));
    /// assert!(!allocator.ignores(MidiChannel::MIN, &soft_pedal));
    /// ```
    #[must_use]
    pub fn ignores(&self, channel: MidiChannel, message: &ChannelVoice) -> bool {
        self.receiver.general_midi().ignores(channel, message)
    }

    /// Returns what `channel` has been told apart from its notes.
    ///
    /// That is its controllers, pressure, pitch wheel and tuning. Read the ones you apply, such as
    /// volume, pan and modulation, when you make a block of sound.
    ///
    /// # Examples
    ///
    /// Volume starts at General MIDI's 100:
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, control_change::ControllerNumber};
    /// use tutti_ump::midi2::{ChannelVoice, ControlValue};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let volume = ControllerNumber::new(7).unwrap();
    /// let change = ChannelVoice::control_change(volume, ControlValue::MAX);
    /// allocator.receive(MidiChannel::MIN, change, &One, |_| None);
    /// assert_eq!(allocator.channel(MidiChannel::MIN).controller(volume), ControlValue::MAX);
    /// ```
    #[must_use]
    pub fn channel(&self, channel: MidiChannel) -> &ChannelSettings {
        self.channel_voice().channel(channel)
    }

    /// Returns the value `controller` of `channel` acts at: the one the channel has, but for a
    /// controller that a Controller Destination Setting routes, and its LSB, which do the work of
    /// their destinations alone (General MIDI 2 section 4.6.2) and so act at the channel's start
    /// for their own.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, control_change::ControllerNumber};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
    ///
    /// let allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let volume = ControllerNumber::CHANNEL_VOLUME;
    /// let start = allocator.channel(MidiChannel::MIN).controller(volume);
    /// assert_eq!(allocator.acting_controller(MidiChannel::MIN, volume), start);
    /// ```
    #[must_use]
    pub fn acting_controller(
        &self,
        channel: MidiChannel,
        controller: tutti_midi1::control_change::ControllerNumber,
    ) -> tutti_ump::midi2::ControlValue {
        self.universal().acting_controller(channel, controller)
    }

    /// Returns `channel`'s settings as they act: those of [`channel`](Self::channel), with a
    /// controller that a Controller Destination Setting routes, and its LSB, at the channel's
    /// start (General MIDI 2 section 4.6.2). [`acting_controller`](Self::acting_controller) agrees
    /// with it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, control_change::ControllerNumber};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
    ///
    /// let allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let volume = ControllerNumber::CHANNEL_VOLUME;
    /// let acting = allocator.acting_channel(MidiChannel::MIN);
    /// assert_eq!(acting.controller(volume), allocator.channel(MidiChannel::MIN).controller(volume));
    /// ```
    #[must_use]
    pub fn acting_channel(&self, channel: MidiChannel) -> ChannelSettings {
        self.universal().acting_channel(channel)
    }

    /// Returns what keeps the voice `id` sounding, such as its key or a pedal.
    ///
    /// Returns `None` for a voice the allocator does not know or has released; see
    /// [`phase`](Self::phase).
    ///
    /// See [`phase`](Self::phase) for an example.
    #[must_use]
    pub fn holds(&self, id: VoiceId) -> Option<Holds> {
        self.note(id)
            .filter(|n| n.release_number.is_none())
            .map(|n| self.gate(n.note))
    }

    /// Returns whether the voice `id` is down, kept by a pedal, or releasing.
    ///
    /// Returns `None` for a voice the allocator does not know.
    ///
    /// # Examples
    ///
    /// A sustain pedal keeps a note after its key comes up:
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
    /// // Control Change 64 is the sustain pedal.
    /// let pedal = ChannelVoice::control_change(ControllerNumber::new(64).unwrap(), ControlValue::MAX);
    /// allocator.receive(channel, pedal, &One, level);
    ///
    /// let [VoiceCommand::Start { id, .. }] = *allocator.receive(channel, on(60), &One, level) else {
    ///     unreachable!()
    /// };
    /// assert_eq!(allocator.phase(id), Some(Phase::Key));
    ///
    /// allocator.receive(channel, off(60), &One, level);
    /// assert_eq!(allocator.phase(id), Some(Phase::Pedal));
    /// assert!(allocator.holds(id).is_some_and(|holds| !holds.is_key_down()));
    /// ```
    #[must_use]
    pub fn phase(&self, id: VoiceId) -> Option<Phase> {
        self.note(id).map(|n| {
            if n.release_number.is_some() {
                Phase::Releasing
            } else if self.gate(n.note).is_key_down() {
                Phase::Key
            } else {
                Phase::Pedal
            }
        })
    }
}
