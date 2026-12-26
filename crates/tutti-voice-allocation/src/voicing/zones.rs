//! MPE zones: which channels a zone holds, and the voices a change of zones reaches.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Returns the MPE zones in force, or `None` for no zone.
    ///
    /// See [`with_layout`](Self::with_layout) for an example.
    #[must_use]
    pub fn layout(&self) -> Option<&L> {
        self.receiver.zones().layout()
    }

    /// Returns which channels the last [`receive`](Self::receive) message reaches.
    ///
    /// A message on a zone's *Manager Channel* (the channel that speaks for the whole zone) reaches
    /// every channel of the zone. Use this to apply a message of your own, such as a Program
    /// Change, to the right channels.
    ///
    /// - [`Scope::Conventional`]: a channel in no zone.
    /// - [`Scope::Zone`]: the whole zone of a Manager Channel.
    /// - [`Scope::Member`]: one member channel.
    /// - `None`: the zone ignores the message.
    ///
    /// # Examples
    ///
    /// A channel in no zone:
    ///
    /// ```
    /// use tutti_midi1::MidiChannel;
    /// use tutti_ump::midi2::{BendValue, ChannelVoice};
    /// use tutti_voice_allocation::Scope;
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let bend = ChannelVoice::PitchBend(BendValue::CENTER);
    /// allocator.receive(MidiChannel::MIN, bend, &One, |_| None);
    /// assert_eq!(allocator.scope(), Some(Scope::Conventional));
    /// ```
    #[must_use]
    pub fn scope(&self) -> Option<Scope> {
        self.scope
    }

    /// Sets the MPE zones, `None` for no zone, and returns what to do.
    ///
    /// Use it for zones your instrument configures or that the MPE Profile enabled. The MPE
    /// Configuration Message does this through [`receive`](Self::receive). The voices of each
    /// channel that joins, leaves or changes zone are cut, and their pitch is told. The slice is
    /// valid until the next call.
    ///
    /// In a zone, each note has its own channel, and its pitch, pressure and third dimension come
    /// as [`VoiceCommand::Control`]s. They replace the key and its tuning, so the channel's
    /// [`channel_pitch`](Self::channel_pitch) is zero.
    ///
    /// # Examples
    ///
    /// Entering a zone tells the pitch of each channel it takes:
    ///
    /// ```
    /// use tutti_mpe::zone::{Configuration, Kind, MemberCount};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceCommand, VoiceConfig, Zones};
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let count = MemberCount::new(3).unwrap();
    /// let zones = Zones::from_zone(Configuration::new(Kind::Lower, count).into());
    ///
    /// let commands = allocator.set_layout(Some(zones));
    /// assert!(commands.iter().any(|c| matches!(c, VoiceCommand::Retune { .. })));
    /// assert_eq!(allocator.layout(), Some(&zones));
    /// ```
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

    pub(super) fn manager_of(&self, channel: MidiChannel) -> Option<MidiChannel> {
        self.layout()?.manager_of(channel)
    }

    /// Each channel's Manager Channel, by channel number.
    pub(super) fn managers(&self) -> [Option<MidiChannel>; CHANNELS] {
        let mut managers = [None; CHANNELS];
        for channel in MidiChannel::all() {
            managers[channel.index()] = self.manager_of(channel);
        }
        managers
    }

    /// Tells the pitch of each channel whose zone is not what it was.
    pub(super) fn retune_moved(&mut self, before: [Option<MidiChannel>; CHANNELS]) {
        let after = self.managers();
        for channel in MidiChannel::all() {
            if before[channel.index()] != after[channel.index()] {
                self.retune(channel);
            }
        }
    }

    /// Tells the instrument where `channel`'s pitch ended up.
    pub(super) fn retune(&mut self, channel: MidiChannel) {
        let bend = self.channel_pitch(channel);
        self.push(VoiceCommand::Retune { channel, bend });
    }
}
