//! Active Sensing, and turning every voice off.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Notes that an Active Sensing message (`FEH`) arrived at `now`.
    ///
    /// *Active Sensing* is a message that a device repeats so that a broken cable is noticed. Once
    /// one has arrived, more input must come before [`deadline`](Self::deadline). The returned
    /// commands turn every voice off if the silence before this one was already too long. The
    /// allocator reads no clock, so `now` is yours to give.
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
    /// # let off = |key| ChannelVoice::note_off(note(key), Velocity::CENTER);
    /// use tutti_voice_allocation::Instant;
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let channel = MidiChannel::MIN;
    /// allocator.receive_active_sensing(Instant::from_micros(0));
    /// assert!(allocator.deadline().is_some());
    ///
    /// let [VoiceCommand::Start { id, .. }] = *allocator.receive(channel, on(60), &One, |_| None) else {
    ///     unreachable!()
    /// };
    ///
    /// // Nothing arrives for a whole second, so the voice is released.
    /// let commands = allocator.on_timeout(Instant::from_micros(1_000_000));
    /// assert!(commands.iter().any(|c| matches!(c, VoiceCommand::Release { id: r, .. } if *r == id)));
    /// assert_eq!(allocator.deadline(), None);
    /// ```
    pub fn receive_active_sensing(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.receive_active_sensing(now);
        self.turn_voices_off(timed_out)
    }

    /// Notes that some other input arrived at `now`.
    ///
    /// Call it before [`receive`](Self::receive) or [`apply_universal`](Self::apply_universal)
    /// reads the message. The returned commands turn every voice off if the silence before was too
    /// long.
    ///
    /// See [`receive_active_sensing`](Self::receive_active_sensing) for an example.
    pub fn receive_other(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.receive_other(now);
        self.turn_voices_off(timed_out)
    }

    /// Returns when to call [`on_timeout`](Self::on_timeout) if no input arrives before.
    ///
    /// It is `None` until Active Sensing has arrived, and after a timeout.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.sensing.deadline()
    }

    /// Turns every voice off if the input has been silent too long at `now`.
    ///
    /// General MIDI 2 section 5.1 asks for this after 330 ms: every voice is released and the
    /// pedals come up. Before the [`deadline`](Self::deadline) nothing happens.
    ///
    /// See [`receive_active_sensing`](Self::receive_active_sensing) for an example.
    pub fn on_timeout(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.on_timeout(now);
        self.turn_voices_off(timed_out)
    }

    pub(super) fn turn_voices_off(&mut self, timed_out: bool) -> &[VoiceCommand] {
        self.begin();
        if timed_out {
            let events = self.receiver.turn_voices_off();
            self.received.extend_from_slice(events);
            self.carry_out();
            self.finish();
        }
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
    }
}
