//! The pitch of a channel and of a note, and the Universal System Exclusive messages.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Returns how far `channel`'s pitch is from its keys, in semitones.
    ///
    /// It is the pitch wheel times its range, plus the device's master tuning, as the last
    /// [`VoiceCommand::Retune`] said. It is zero for a channel of an MPE zone, whose notes are each
    /// told their whole pitch.
    ///
    /// # Examples
    ///
    /// A full pitch bend, with a range of 2 semitones:
    ///
    /// ```
    /// use tutti_midi1::MidiChannel;
    /// use tutti_ump::midi2::{BendValue, ChannelVoice};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// assert_eq!(allocator.channel_pitch(MidiChannel::MIN).get(), 0.0);
    ///
    /// let bend = ChannelVoice::PitchBend(BendValue::MAX);
    /// allocator.receive(MidiChannel::MIN, bend, &One, |_| None);
    /// assert!((allocator.channel_pitch(MidiChannel::MIN).get() - 2.0).abs() < 1e-6);
    /// ```
    #[must_use]
    pub fn channel_pitch(&self, channel: MidiChannel) -> Semitones {
        self.channel_voice().channel_pitch(channel)
    }

    /// Tells every voice of the note `note` that its key now sounds at `key`, and its own bend
    /// again where it has one.
    pub(super) fn tune_voices(&mut self, note: NoteId, key: Semitones) {
        let bend = self
            .channel_voice()
            .note_pitch(note)
            .map_or(Semitones::new(0.0), |pitch| pitch.per_note_bend);
        for i in 0..self.notes.len() {
            if self.notes[i].note == note {
                let id = self.notes[i].id;
                let tune = Semitones::new(key.get() - f64::from(self.notes[i].key.get()));
                self.push(VoiceCommand::Tune { id, tune });
                if self.notes[i].own_pitch || bend.get() != 0.0 {
                    let control = NoteControl::Pitch {
                        key,
                        per_note_bend: bend,
                    };
                    self.control_voice(i, control);
                }
            }
        }
    }

    /// What a start of the note being struck, at `key` with `tune`, says besides them: the
    /// pitch of its own where it has one, and its pressure.
    pub(super) fn told_at_start(
        &self,
        key: NoteNumber,
        tune: Semitones,
    ) -> (Option<Semitones>, ControlValue) {
        let note = self.strike_note;
        let own_pitch = self.channel_voice().note_pitch(note).and_then(|pitch| {
            let tuned = f64::from(key.get()) + tune.get();
            let own = pitch.per_note_bend.get() != 0.0 || (pitch.key.get() - tuned).abs() > 1e-9;
            own.then(|| pitch.key + pitch.per_note_bend)
        });
        let pressure = self.channel_voice().note_pressure(note);
        (own_pitch, pressure.unwrap_or(ControlValue::MIN))
    }

    /// How far the key of the note `note`, which sounds, is from equal temperament.
    pub(super) fn note_tune(&self, note: NoteId) -> Semitones {
        self.universal()
            .note_tuning(note)
            .unwrap_or(Semitones::new(0.0))
    }

    /// Reads one Universal System Exclusive message and returns what to do and what to send back.
    ///
    /// These are messages that MIDI defines for all makers, such as Master Volume and General MIDI
    /// System On. An [`InputReader`](crate::InputReader) finds them and says which are for this
    /// device. The commands are valid until the next call.
    ///
    /// # What each message does
    ///
    /// - **Master Volume and Balance** (M1 p.57) change the [`master`](Self::master) levels, which
    ///   you apply to your output. No command.
    /// - **Master Fine and Coarse Tuning** (CA-025) move every channel's pitch: a
    ///   [`VoiceCommand::Retune`] for each channel except the Rhythm Channels.
    /// - **General MIDI System On, Level 2 System On and System Off** (M1 p.52, GM2 section 4.9)
    ///   mute every note with [`VoiceCommand::Cut`], releasing ones too, and return the device to
    ///   its start. See below.
    /// - **The MIDI Tuning Standard** stores tables of pitches in the tuning programs. See below.
    /// - **The effects, Controller Destination Setting and Key-Based Instrument Control** are kept
    ///   for you to read. A destination that moves a channel's pitch sends a
    ///   [`VoiceCommand::Retune`].
    /// - **Identity Request and Reply** (M1 p.40) get no command.
    ///
    /// # General MIDI System messages
    ///
    /// Controllers return to their defaults (volume 100, pan centre, no registered parameter), the
    /// pedals come up, and keys that are down are forgotten. Master tuning, volume and balance that
    /// were sent to all devices return to their defaults; those sent to this device's own number
    /// stay.
    ///
    /// System On is General MIDI's start: every channel polyphonic (GM2 section 2.5), a pitch bend
    /// range of 2 semitones (RP-003) and Channel 10 the only Rhythm Channel. System Off is your own
    /// start: [`VoiceConfig::mode`], [`VoiceConfig::bend_range`] and
    /// [`VoiceConfig::rhythm_channels`]. A [`VoiceCommand::Retune`] follows for every channel.
    ///
    /// # Tuning messages
    ///
    /// A single-note change or a dump stores into the tuning program it names (bank 0 if it names
    /// no bank). A real-time change, and Scale/Octave Tuning, send a [`VoiceCommand::Tune`] to each
    /// sounding note that now sounds elsewhere. A change that is not real-time, and a dump, tell no
    /// voice. A program or bank that there is no room for is ignored and counted in
    /// [`losses`](Self::losses). A dump request for this device or all devices is answered in
    /// [`Response::reply`].
    ///
    /// # Examples
    ///
    /// General MIDI System On mutes a sounding note:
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
    /// use tutti_universal_sysex::universal::NonRealTime;
    /// use tutti_universal_sysex::{Addressed, Recipient, Universal, gm};
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let started = allocator.receive(MidiChannel::MIN, on(60), &One, |_| None);
    /// let [VoiceCommand::Start { id, .. }] = *started else { unreachable!() };
    ///
    /// let reset = Addressed {
    ///     device_id: Recipient::AllCall,
    ///     message: Universal::NonRealTime(NonRealTime::GeneralMidi(gm::Mode::SystemOn)),
    /// };
    /// let response = allocator.apply_universal(reset);
    /// assert!(response.commands.contains(&VoiceCommand::Cut(id)));
    /// ```
    pub fn apply_universal(&mut self, heard: Addressed) -> Response<'_> {
        self.begin();
        let reply = self.receiver.receive_universal(heard);
        self.drain();
        self.carry_out();
        self.finish();
        Response {
            commands: &self.out,
            reply,
        }
    }

    /// Stores `table` as tuning program `program` of `bank`, without moving any sounding note.
    ///
    /// Use it to load tunings when the instrument is built. Tuning messages are handled by
    /// [`apply_universal`](Self::apply_universal).
    ///
    /// # Errors
    ///
    /// Returns [`NoSuchTuning`] if there is no such bank or program
    /// ([`VoiceConfig::tuning`]). It is not counted in [`losses`](Self::losses).
    ///
    /// # Examples
    ///
    /// The default room is one bank of 128 programs:
    ///
    /// ```
    /// use tutti_midi1::U7;
    /// use tutti_universal_sysex::tuning::KeyTable;
    /// use tutti_voice_allocation::{VoiceAllocator, VoiceConfig};
    ///
    /// let mut allocator = VoiceAllocator::new(VoiceConfig::default());
    /// let table = KeyTable::equal_temperament();
    ///
    /// assert!(allocator.store_tuning(U7::MIN, U7::MIN, table).is_ok());
    /// assert_eq!(allocator.tuning(U7::MIN, U7::MIN), Some(&table));
    /// // There is no second bank.
    /// assert!(allocator.store_tuning(U7::new(1).unwrap(), U7::MIN, table).is_err());
    /// ```
    pub fn store_tuning(
        &mut self,
        bank: U7,
        program: U7,
        table: KeyTable,
    ) -> Result<(), NoSuchTuning> {
        self.receiver.set_table(bank, program, table)
    }

    /// Returns the table of tuning program `program` of `bank`, if there is room for it.
    ///
    /// See [`store_tuning`](Self::store_tuning) for an example.
    #[must_use]
    pub fn tuning(&self, bank: U7, program: U7) -> Option<&KeyTable> {
        self.universal().tuning().table(bank, program)
    }

    /// Returns how much the allocator could not keep, as a count that only grows.
    ///
    /// *Refused* counts tuning messages for a bank or program it has no room for, which changed
    /// nothing. *Evicted* counts per-note values and notes dropped from a full table.
    #[must_use]
    pub fn losses(&self) -> Losses {
        {
            let mut losses = self.receiver.losses();
            losses += self.refused;
            losses
        }
    }

    /// Returns the Master Volume, Balance and Tuning that Universal messages set.
    ///
    /// The tuning already moves the voices. Apply the volume and balance to your output, by General
    /// MIDI 2's law ([`tutti_general_midi::master::gain`]) and by
    /// [`tutti_general_midi::master::side_gains`] (M1 p.57, CA-025).
    #[must_use]
    pub fn master(&self) -> &Master {
        self.universal().master()
    }
}
