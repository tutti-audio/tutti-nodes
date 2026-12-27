//! A strike's voices: the slots they take, stealing, repeated keys and exclusive groups.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// The voices `patch` makes of a strike.
    pub(super) fn specs<P: Patch + ?Sized>(
        &self,
        patch: &P,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: Velocity,
    ) -> ([VoiceSpec; MAX_SPECS], usize) {
        let mut specs = [VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        }; MAX_SPECS];
        let mut count = 0;
        let strike = Strike {
            channel,
            key,
            velocity,
            program: self.program(channel),
            role: self.role(channel),
        };
        patch.voices(strike, &mut |s| {
            if count < MAX_SPECS {
                specs[count] = s;
                count += 1;
            }
        });
        (specs, count)
    }

    pub(super) fn note_on<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        levels: Levels<'_>,
    ) {
        let id = self.minted;
        self.minted = id.next_minted();
        self.strike += 1;
        self.strike_note = id;
        self.reconcile(levels);
        // The receiver glides from it and uses it up; a Mono channel also needs
        // it, to know which releasing voice it moves.
        let source = self.channel_notes().portamento_source(channel);
        self.feed_receiver(channel, message, id, |_| None);
        let mono = self.channel_notes().is_mono(channel);
        for i in 0..self.received.len() {
            let event = match self.received[i] {
                Event::Note(event) => event,
                event => {
                    self.carry(event);
                    continue;
                }
            };
            match event {
                channel_notes::Event::Start(struck) if mono => {
                    let takeover = Takeover {
                        moving_from: None,
                        source,
                    };
                    self.play_mono(struck, takeover, patch, levels);
                }
                channel_notes::Event::Retrigger { to, .. } if mono => {
                    let takeover = Takeover {
                        moving_from: None,
                        source,
                    };
                    self.play_mono(to, takeover, patch, levels);
                }
                channel_notes::Event::Retarget { from, to } if mono => {
                    let takeover = Takeover {
                        moving_from: Some(from),
                        source,
                    };
                    self.play_mono(to, takeover, patch, levels);
                }
                channel_notes::Event::Start(struck)
                | channel_notes::Event::Retrigger { to: struck, .. } => {
                    self.play_poly(struck, patch, levels);
                }
                // A Portamento Control names a key that sounds: its voices
                // glide to the new one without re-attacking, and no new voice
                // is assigned (M1 p.16).
                channel_notes::Event::Retarget { from, to } => self.glide_voices(from, to),
                event => self.gate_event(event),
            }
        }
        if !self.notes.iter().any(|n| n.note == id) {
            self.end_sound(channel, id);
        }
    }

    /// The voices of a strike on a polyphonic channel.
    pub(super) fn play_poly<P: Patch + ?Sized>(
        &mut self,
        struck: Struck,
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
        if self.rules.retrigger == Retrigger::Replace {
            self.replace(channel, key);
        }
        let (specs, count) = self.specs(patch, channel, key, velocity);
        for &spec in &specs[..count] {
            self.start_poly(channel, key, velocity, spec, levels, glide_from);
        }
    }

    /// Releases every earlier strike of `key` on `channel`: its voices, and the
    /// receiver's note, so the next Note Off is for the new one.
    pub(super) fn replace(&mut self, channel: MidiChannel, key: NoteNumber) {
        let new = self.strike_note;
        let release_number = self.take_release_number();
        for i in 0..self.notes.len() {
            let n = &mut self.notes[i];
            if n.channel == channel && n.key == key && n.release_number.is_none() {
                n.release_number = Some(release_number);
                n.recapturable = false;
                let (id, note) = (n.id, n.note);
                self.receiver.release(note);
                self.push(VoiceCommand::Release {
                    id,
                    velocity: Velocity::CENTER,
                });
            }
        }
        // A key that is down with no voice goes too.
        loop {
            let earlier = self
                .channel_notes()
                .keys_down(channel)
                .find(|down| down.key == key && down.id != new);
            let Some(earlier) = earlier else {
                break;
            };
            self.receiver.release(earlier.id);
        }
    }

    /// Liveness is read on a note message only: a voice the instrument no
    /// longer has (it ended, as a sampler's does at its sample's end) leaves
    /// the table, so the polyphony, the steal and a return to a key that is down see
    /// what sounds.
    pub(super) fn reconcile(&mut self, levels: Levels<'_>) {
        let retired = &mut self.retired;
        self.notes.retain(|n| {
            let alive = levels(n.id).is_some();
            let gone = Retired::from_note(n);
            if !alive && retired.len() < retired.capacity() && !retired.contains(&gone) {
                retired.push(gone);
            }
            alive
        });
        self.end_silent_notes();
    }

    /// A voice left the table: its note is ended once no voice has it
    /// ([`end_silent_notes`](Self::end_silent_notes)).
    pub(super) fn retire(&mut self, note: Retired) {
        if self.retired.len() < self.retired.capacity() && !self.retired.contains(&note) {
            self.retired.push(note);
        }
    }

    /// Ends in the receiver every note whose voices have all left the table, so
    /// its number stops moving it.
    pub(super) fn end_silent_notes(&mut self) {
        for i in 0..self.retired.len() {
            let gone = self.retired[i];
            if !self.notes.iter().any(|n| n.note == gone.note) {
                self.end_sound(gone.channel, gone.note);
            }
        }
    }

    /// The receiver's note `id` on `channel` has no voice left to sound it. On a
    /// Mono channel its key stays down, to be returned to. Elsewhere the note is
    /// released too: a Note Off of its key is then for a strike that still
    /// sounds, and a Rhythm Channel's note, which may take none, is not kept for
    /// good.
    pub(super) fn end_sound(&mut self, channel: MidiChannel, id: NoteId) {
        if !self.channel_notes().is_mono(channel) {
            self.receiver.release(id);
        }
        self.receiver.end(id);
    }

    /// A voice of an exclusive class ends the sounding voices of that class in
    /// its scope (SF2 2.04 section 8.1.2, generator 57), on any channel, never
    /// one of its own strike. The spec says rapidly terminated, not cut: the
    /// voices are told to [`VoiceCommand::Damp`], once, and count as released from
    /// then on. `except` is a (channel, tag) taken over in place instead
    /// (mono), which is not damped.
    pub(super) fn damp_exclusive(&mut self, spec: VoiceSpec, except: Option<(MidiChannel, u32)>) {
        if !self.rules.exclusive_groups || spec.group.is_none() {
            return;
        }
        let strike = self.strike;
        let release_number = self.take_release_number();
        for i in 0..self.notes.len() {
            let n = &mut self.notes[i];
            if n.group == spec.group
                && n.scope == spec.scope
                && n.strike != strike
                && !n.damped
                && except != Some((n.channel, n.tag))
            {
                n.damped = true;
                n.release_number.get_or_insert(release_number);
                n.recapturable = false;
                let (id, channel, note) = (n.id, n.channel, n.note);
                self.push(VoiceCommand::Damp(id));
                self.fade_damped(channel, note);
            }
        }
    }

    /// A note whose voices are all damped fades: no pedal keeps it and no
    /// Portamento Control names it, and it follows its number's per-note values
    /// until the instrument no longer has a voice of it (M2-104 section 7.4.5,
    /// p. 51). On a Mono channel its key stays down, to be returned to.
    pub(super) fn fade_damped(&mut self, channel: MidiChannel, id: NoteId) {
        if id != self.strike_note && !self.notes.iter().any(|n| n.note == id && !n.damped) {
            if !self.channel_notes().is_mono(channel) {
                self.receiver.release(id);
            }
            self.receiver.stop_fading(id);
        }
    }

    pub(super) fn start_poly(
        &mut self,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: Velocity,
        spec: VoiceSpec,
        levels: Levels<'_>,
        from: Option<NoteNumber>,
    ) {
        self.damp_exclusive(spec, None);
        let steal = if self.notes.len() < self.rules.polyphony.get() {
            None
        } else if let Some(v) = self.victim(levels) {
            Some(v)
        } else {
            return;
        };
        self.start(channel, key, velocity, spec, steal, from);
    }

    pub(super) fn start(
        &mut self,
        channel: MidiChannel,
        key: NoteNumber,
        velocity: Velocity,
        spec: VoiceSpec,
        steal: Option<VoiceId>,
        from: Option<NoteNumber>,
    ) {
        let glide = self.glide(channel, from, key);
        let tune = self.note_tune(self.strike_note);
        let (own_pitch, pressure) = self.told_at_start(key, tune);
        if let Some(v) = steal
            && let Ok(i) = self.notes.binary_search_by_key(&v, |n| n.id)
        {
            let gone = Retired::from_note(&self.notes.remove(i));
            self.retire(gone);
        }
        let id = VoiceId(self.next);
        self.next += 1;
        self.notes.push(Note {
            id,
            note: self.strike_note,
            strike: self.strike,
            channel,
            key,
            group: spec.group,
            scope: spec.scope,
            tag: spec.tag,
            release_number: None,
            damped: false,
            recapturable: true,
            own_pitch: own_pitch.is_some(),
        });
        self.push(VoiceCommand::Start {
            id,
            channel,
            key,
            tune,
            own_pitch,
            pressure,
            velocity,
            spec,
            steal,
            glide,
        });
    }

    /// Who gives way, in one pass over the notes (which are in id order, so the
    /// first of equals is the oldest): released voices first, by [`ReleasedOrder`];
    /// then by [`Order`]. A strike's own voices are not candidates.
    pub(super) fn victim(&self, levels: Levels<'_>) -> Option<VoiceId> {
        let Steal::By(order) = self.rules.steal else {
            return None;
        };
        let mut best: Option<(&Note, f64)> = None;
        for n in &self.notes {
            let level = levels(n.id).map_or(0.0, Amplitude::get);
            if n.strike == self.strike {
                continue;
            }
            let better = best.is_none_or(|(b, bl)| match (n.release_number, b.release_number) {
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (Some(number), Some(best_number)) => match self.rules.released_order {
                    ReleasedOrder::Quietest => level.total_cmp(&bl).is_lt(),
                    ReleasedOrder::LongestAgo => number < best_number,
                },
                (None, None) => match order {
                    Order::Oldest => false,
                    Order::Newest => true,
                    Order::Quietest => level.total_cmp(&bl).is_lt(),
                    Order::HighestNote => n.key > b.key,
                    Order::LowestNote => n.key < b.key,
                },
            });
            if better {
                best = Some((n, level));
            }
        }
        best.map(|(n, _)| n.id)
    }

    /// Cuts every voice `which` picks.
    pub(super) fn cut_where(&mut self, which: impl Fn(&Note) -> bool) {
        let mut i = 0;
        while i < self.notes.len() {
            if which(&self.notes[i]) {
                let id = self.notes[i].id;
                self.push(VoiceCommand::Cut(id));
                let gone = Retired::from_note(&self.notes.remove(i));
                self.retire(gone);
            } else {
                i += 1;
            }
        }
    }
}
