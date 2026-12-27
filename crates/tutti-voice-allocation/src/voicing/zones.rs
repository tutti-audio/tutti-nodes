//! MPE zones: which channels a zone holds, and the voices a change of zones reaches.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Returns the MPE zones in force, or `None` for no zone.
    ///
    /// See [`with_layout`](Self::with_layout) for an example.
    #[must_use]
    pub fn layout(&self) -> Option<L> {
        self.receiver.layout()
    }

    /// Sets the MPE zones, `None` for no zone, and returns what to do.
    ///
    /// Use it for zones your instrument configures or that the MPE Profile enabled. The MPE
    /// Configuration Message does this through [`receive`](Self::receive). The voices of each
    /// channel that joins, leaves or changes zone are cut, and their pitch is told. The slice is
    /// valid until the next call.
    ///
    /// In a zone, each note has its own channel, and its bend, pressure and third dimension come
    /// as [`VoiceCommand::Control`]s. A Member Channel's [`channel_pitch`](Self::channel_pitch)
    /// is its tuning alone: the bend of its zone is in each note's pitch.
    ///
    /// # Examples
    ///
    /// Entering a zone tells the pitch of each channel it moves, here one that loses its bend:
    ///
    /// ```
    /// use tutti_midi1::MidiChannel;
    /// use tutti_mpe::zone::{Configuration, Kind, MemberCount};
    /// use tutti_ump::midi2::{BendValue, ChannelVoice};
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceCommand, VoiceConfig, Zones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let member = MidiChannel::new(1).unwrap();
    /// let bend = ChannelVoice::PitchBend(BendValue::MAX);
    /// allocator.receive(member, bend, &One, |_| None);
    /// let count = MemberCount::new(3).unwrap();
    /// let zones = Zones::from_zone(Configuration::new(Kind::Lower, count).into());
    ///
    /// let commands = allocator.set_layout(Some(zones));
    /// assert!(commands.iter().any(|c| matches!(c, VoiceCommand::Retune { .. })));
    /// assert_eq!(allocator.layout(), Some(zones));
    /// ```
    pub fn set_layout(&mut self, layout: Option<L>) -> &[VoiceCommand] {
        self.begin();
        self.receiver.set_layout(layout);
        self.drain();
        self.carry_out();
        self.finish();
        &self.out
    }

    /// Tells the instrument where `channel`'s pitch ended up.
    pub(super) fn retune(&mut self, channel: MidiChannel) {
        let bend = self.channel_pitch(channel);
        self.push(VoiceCommand::Retune { channel, bend });
    }
}
