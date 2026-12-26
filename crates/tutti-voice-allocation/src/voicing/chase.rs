//! The messages that bring another receiver to this one's state, and the translation of MIDI 1.0.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Writes the messages that bring a new allocator to this one's state.
    ///
    /// Use it when another instrument takes over mid-song. `emit` receives each packet, on `group`,
    /// and there are at most [`chase_messages`](VoiceAllocator::chase_messages) of them. The new
    /// allocator needs the same [`VoiceConfig`].
    ///
    /// # What is written
    ///
    /// - The MPE zones, first, since entering one resets a channel: a message that turns off each
    ///   zone given to [`with_layout`](Self::with_layout) that is gone, then one for each zone.
    ///   Zones that no message describes are given to the new allocator with
    ///   [`set_layout`](Self::set_layout) before the first packet.
    /// - The tuning programs that have changed, as messages that move no sounding note.
    /// - General MIDI System On, if that was the last system message read.
    /// - The effects, Master Volume, Balance and Tuning, Scale/Octave Tuning, Controller
    ///   Destination Settings and Key-Based Instrument Controls that have changed.
    /// - Each channel's controllers, pressure, wheel, registered parameters, pedals that are down,
    ///   a Portamento Control still waiting for its note, mode, program, and role or Drum Set.
    /// - For each channel of a zone, its bend range, mode, pitch bend, pressure and Control Change
    ///   74.
    ///
    /// Notes are not carried: a sounding note is not struck again. Nor are the sostenuto's captured
    /// keys, the per-note controllers, or the key that a portamento slides from.
    ///
    /// # Feeding the new allocator
    ///
    /// Give it every packet in order. A channel message goes to [`receive`](Self::receive). A
    /// System Exclusive packet goes through a [`Reader`](tutti_universal_sysex::universal::Reader)
    /// of `group` to [`apply_universal`](Self::apply_universal). Carry out the commands of both.
    ///
    /// # Examples
    ///
    /// Count the packets and check the bound:
    ///
    /// ```
    /// use tutti_ump::Group;
    /// use tutti_voice_allocation::{Capacity, VoiceAllocator, VoiceConfig};
    ///
    /// let allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let mut packets = 0;
    /// allocator.chase(Group::MIN, |_packet| packets += 1);
    /// assert!(packets <= VoiceAllocator::chase_messages(Capacity::DEFAULT));
    /// ```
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

    /// Reads a MIDI 1.0 channel message as the MIDI 2.0 message [`receive`](Self::receive) takes.
    ///
    /// This follows the Default Translation (M2-104 Appendix D.3). A Note On at velocity 0 is a
    /// Note Off. Control Change 88 is a prefix for the next velocity. The Data Entry, Increment and
    /// Decrement controllers of a registered parameter become its value (RP-018).
    ///
    /// Returns `None` for a message that is part of a sequence that is not complete yet. The
    /// selected parameter is remembered, so pass every message of a MIDI 1.0 input through here.
    ///
    /// # Examples
    ///
    /// A Note On at velocity 0 is a Note Off:
    ///
    /// ```
    /// use tutti_midi1::{MidiChannel, U7, channel_voice};
    /// use tutti_midi1::channel_voice::NoteNumber;
    /// use tutti_ump::midi2::ChannelVoice;
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let note = NoteNumber::new(60).unwrap();
    /// let silent = channel_voice::Message::NoteOn { note, velocity: U7::MIN };
    /// let translated = allocator.translate(MidiChannel::MIN, silent);
    /// assert!(matches!(translated, Some(ChannelVoice::NoteOff { .. })));
    /// ```
    pub fn translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        self.receiver.translate(channel, message)
    }
}
