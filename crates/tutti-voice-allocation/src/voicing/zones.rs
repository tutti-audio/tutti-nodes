//! MPE zones: which channels a zone holds, and the voices a change of zones reaches.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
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
