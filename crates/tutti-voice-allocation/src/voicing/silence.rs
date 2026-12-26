//! Turning every voice off, and muting every note.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Releases every voice, those a pedal keeps too, and lifts the pedals.
    ///
    /// Call it when the input has been silent too long after Active Sensing, as General MIDI 2
    /// section 5.1 asks: an [`InputReader`](crate::InputReader) says when.
    ///
    /// # Examples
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
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let channel = MidiChannel::MIN;
    /// let [VoiceCommand::Start { id, .. }] = *allocator.receive(channel, on(60), &One, |_| None) else {
    ///     unreachable!()
    /// };
    ///
    /// let commands = allocator.turn_voices_off();
    /// assert!(commands.iter().any(|c| matches!(c, VoiceCommand::Release { id: r, .. } if *r == id)));
    /// ```
    pub fn turn_voices_off(&mut self) -> &[VoiceCommand] {
        self.begin();
        let events = self.receiver.turn_voices_off();
        self.received.extend_from_slice(events);
        self.carry_out();
        self.finish();
        &self.out
    }

    /// A General MIDI System message reset the receiver: every voice goes, and
    /// every channel's pitch is to be read again.
    pub(super) fn mute_all(&mut self) {
        for i in 0..self.notes.len() {
            let id = self.notes[i].id;
            self.push(VoiceCommand::Cut(id));
        }
        self.notes.clear();
        for channel in MidiChannel::all() {
            self.retune(channel);
        }
        self.push(VoiceCommand::ResetPitches);
    }
}
