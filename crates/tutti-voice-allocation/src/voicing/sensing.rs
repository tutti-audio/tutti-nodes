//! Active Sensing, and turning every voice off.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// An Active Sensing (`FEH`) arrived at `now`: from here input is expected
    /// before [`deadline`](Self::deadline). Returns the commands that turn every
    /// voice off when the silence before it was already too long.
    pub fn receive_active_sensing(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.receive_active_sensing(now);
        self.turn_voices_off(timed_out)
    }

    /// Any other input arrived at `now`: call it before [`receive`](Self::receive)
    /// or [`apply_universal`](Self::apply_universal) reads it. Returns the
    /// commands that turn every voice off when the silence before it was too
    /// long.
    pub fn receive_other(&mut self, now: Instant) -> &[VoiceCommand] {
        let timed_out = self.sensing.receive_other(now);
        self.turn_voices_off(timed_out)
    }

    /// When to call [`on_timeout`](Self::on_timeout), if no input arrives
    /// before. `None` while no Active Sensing has arrived, and after a timeout.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.sensing.deadline()
    }

    /// Turns every voice off when the input has been silent too long at `now`,
    /// as General MIDI 2 section 5.1 asks: each voice is released and the pedals
    /// come up. Nothing before the [`deadline`](Self::deadline).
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
