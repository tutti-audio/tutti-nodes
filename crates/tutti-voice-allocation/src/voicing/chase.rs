//! The messages that bring another receiver to this one's state, and the translation of MIDI 1.0.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Writes what brings a fresh core of the same rules to this one's General
    /// MIDI status, channels and device settings, for the instrument that takes over
    /// ([`Receiver::chase`](tutti_general_midi::receiver::Receiver::chase)).
    /// Every packet is on `group`, and there are at most
    /// [`chase_messages`](VoiceAllocator::chase_messages) of its
    /// [`VoiceConfig::tuning`] of them:
    ///
    /// - an MPE Configuration Message that turns off each zone
    ///   [`with_layout`](Self::with_layout) was given and this core no longer
    ///   has, then one for each zone, first, since entering one
    ///   resets a channel (zones no such message configures are given to the
    ///   successor with [`set_layout`](Self::set_layout) before the first
    ///   packet);
    /// - each tuning program that is not as it starts, as non-real-time MIDI Tuning
    ///   messages, which move no sounding note;
    /// - when a General MIDI System On is what the core last read (no System
    ///   Off or [`reset`](Self::reset) since), that message, as a SysEx7
    ///   packet to all devices;
    /// - among these, as SysEx7 packets, the effects, Master Volume, Balance and
    ///   Tuning, Scale/Octave Tuning, Controller Destination Settings and
    ///   Key-Based Instrument Controls that are not as they start;
    /// - MIDI 2.0 Channel Voice messages: each channel's `ControllerState`
    ///   (the controllers, pressure, wheel and registered controllers that
    ///   differ from that status's), the damper, Portamento On/Off, Hold 2 and
    ///   the Legato Footswitch that are down as Control Changes at 127, a waiting
    ///   Portamento Control, a Mono or Poly mode other than the status's as its
    ///   Mode message, a Program Change with its bank for each Melody Channel that
    ///   has a program, and one for each channel whose role or Drum Set the
    ///   successor would not otherwise have;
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
    /// per-note controllers and the key a portamento glides from.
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
}
