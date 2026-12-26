//! Note Off and the gate: what releases, cuts and recaptures voices.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    pub(super) fn note_off<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        levels: Levels<'_>,
    ) {
        self.reconcile(levels);
        // The last-note priority: the most recent key that is down returns. A
        // Note Off strikes nothing, so the id is not used.
        self.feed_receiver(channel, message, NoteId::default(), |mut keys| {
            keys.next_back().map(|down| down.id)
        });
        for i in 0..self.received.len() {
            let Event::GeneralMidi(Plain::Universal(Heard::ChannelVoice(
                ump_receiver::Event::Note(event),
            ))) = self.received[i]
            else {
                continue;
            };
            match event {
                channel_notes::Event::Start(back) => self.return_to(back, None, patch, levels),
                channel_notes::Event::Retrigger { to, .. } => {
                    self.return_to(to, None, patch, levels);
                }
                channel_notes::Event::Retarget { from, to } => {
                    self.return_to(to, Some(from), patch, levels);
                }
                event => self.gate_event(event),
            }
        }
    }

    /// Carries out what the receiver says of a note that already sounds.
    pub(super) fn gate_event(&mut self, event: channel_notes::Event<NoteId, NoteData>) {
        match event {
            channel_notes::Event::Release { id, velocity } => {
                let velocity = velocity.map_or(Velocity::CENTER, |data| data.velocity);
                let release_number = self.take_release_number();
                for i in 0..self.notes.len() {
                    let n = &mut self.notes[i];
                    if n.note == id && n.release_number.is_none() {
                        n.release_number = Some(release_number);
                        let id = n.id;
                        self.push(VoiceCommand::Release { id, velocity });
                    }
                }
            }
            channel_notes::Event::Stop(id) => self.cut_where(|n| n.note == id),
            channel_notes::Event::Recapture(id) => {
                for i in 0..self.notes.len() {
                    let n = &mut self.notes[i];
                    if n.note == id && n.release_number.is_some() && n.recapturable {
                        n.release_number = None;
                        let id = n.id;
                        self.push(VoiceCommand::Recapture(id));
                    }
                }
            }
            // A note that is given a sound is the note message's to place.
            channel_notes::Event::Start(_)
            | channel_notes::Event::Retarget { .. }
            | channel_notes::Event::Retrigger { .. } => {}
        }
    }
}
