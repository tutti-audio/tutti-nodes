//! A Mono or Legato channel: taking a voice over, gliding, and the return to a key that is down.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// The glide a note on `key` makes from `from`, the receiver's source note.
    pub(super) fn glide(
        &self,
        channel: MidiChannel,
        from: Option<NoteNumber>,
        key: NoteNumber,
    ) -> Option<Glide> {
        let from = from?;
        // As it acts: a routed Portamento Time glides as at its start (General MIDI 2 section
        // 4.6.2).
        let steps = self.acting_channel(channel).portamento_time_steps();
        let time = portamento_time::glide_time_between(from, key, steps);
        let from_tune = self.universal().key_tuning(channel, from);
        Some(Glide {
            from,
            from_tune,
            time,
        })
    }

    /// Moves the voices of the receiver's note `from` to `to`, gliding, with no
    /// new attack: the open ones, else the releasing ones (M1 p.16: a currently
    /// sounding voice). A damped voice is being ended and is not moved.
    pub(super) fn glide_voices(&mut self, from: NoteId, to: Struck) {
        let of_source = |n: &Note| n.note == from && !n.damped;
        let open = self
            .notes
            .iter()
            .any(|n| of_source(n) && n.release_number.is_none());
        for i in 0..self.notes.len() {
            let n = self.notes[i];
            if of_source(&n) && !(open && n.release_number.is_some()) {
                self.move_voice(i, to);
            }
        }
    }

    /// Moves the voice at `i` to the note `to` without a new attack.
    pub(super) fn move_voice(&mut self, i: usize, to: Struck) {
        let glide = self.glide(to.channel, to.glide_from, to.key);
        let tune = self.note_tune(to.id);
        let (own_pitch, pressure) = self.told_at_start(to.key, tune);
        let n = &mut self.notes[i];
        let old = Retired::from_note(n);
        n.release_number = None;
        n.recapturable = true;
        n.own_pitch = own_pitch.is_some();
        n.key = to.key;
        n.strike = self.strike;
        n.note = self.strike_note;
        let id = n.id;
        self.retire(old);
        self.push(VoiceCommand::Retarget {
            id,
            key: to.key,
            tune,
            own_pitch,
            pressure,
            velocity: to.data.velocity,
            glide,
        });
    }

    /// Mono and legato: the channel has one note, and a new key takes over the
    /// voices of the note it had, layer by layer (equal tags), sounding or
    /// released (a released tail is cut, as on a monosynth).
    pub(super) fn play_mono<P: Patch + ?Sized>(
        &mut self,
        struck: Struck,
        takeover: Takeover,
        patch: &P,
        levels: Levels<'_>,
    ) {
        let Struck {
            channel,
            key,
            data: Started { velocity, .. },
            glide_from,
            ..
        } = struck;
        let Takeover {
            moving_from,
            source,
        } = takeover;
        let (specs, count) = self.specs(patch, channel, key, velocity);
        let strike = self.strike;
        for &spec in &specs[..count] {
            self.damp_exclusive(spec, Some((channel, spec.tag)));
            // The prior voice of this layer: of the note the sound moves from,
            // then a sounding one before a tail.
            let prior = self
                .notes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.channel == channel && n.tag == spec.tag && n.strike != strike)
                .min_by_key(|(_, n)| (moving_from != Some(n.note), n.release_number.is_some()))
                .map(|(i, _)| i);
            match prior {
                // Legato moves a voice still open; a Portamento Control moves one
                // that sounds its source key, releasing or not (M1 p.16).
                Some(i)
                    if moving_from.is_some_and(|from| {
                        let n = &self.notes[i];
                        !n.damped
                            && (n.note == from && n.release_number.is_none()
                                || source == Some(n.key))
                    }) =>
                {
                    self.move_voice(i, struck);
                }
                Some(i) => {
                    let id = self.notes[i].id;
                    self.start(channel, key, velocity, spec, Some(id), glide_from);
                }
                None => self.start_poly(channel, key, velocity, spec, levels, glide_from),
            }
        }
        // Layers the new key lacks go.
        let release_number = self.take_release_number();
        for i in 0..self.notes.len() {
            let n = &mut self.notes[i];
            if n.channel == channel && n.strike != strike && n.release_number.is_none() {
                n.release_number = Some(release_number);
                n.recapturable = false;
                let id = n.id;
                self.push(VoiceCommand::Release {
                    id,
                    velocity: Velocity::DEFAULT_RELEASE,
                });
            }
        }
    }

    /// The sound of a Mono channel goes back to the key `back`, which is down.
    pub(super) fn return_to<P: Patch + ?Sized>(
        &mut self,
        back: Struck,
        moving_from: Option<NoteId>,
        patch: &P,
        levels: Levels<'_>,
    ) {
        self.strike += 1;
        self.strike_note = back.id;
        let takeover = Takeover {
            moving_from,
            source: None,
        };
        self.play_mono(back, takeover, patch, levels);
        if !self.notes.iter().any(|n| n.note == back.id) {
            self.end_sound(back.id);
        }
    }
}
