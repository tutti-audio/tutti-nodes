//! What the receiver says of a channel and of a voice.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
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
}
