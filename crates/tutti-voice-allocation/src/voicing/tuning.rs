//! The pitch of a channel and of a note, and the Universal System Exclusive messages.

use super::*;

impl<L: Layout> VoiceAllocator<L> {
    /// Where `channel`'s pitch stands now: its wheel over its sensitivity, and
    /// the device's master tuning. What the last
    /// [`VoiceCommand::Retune`] for it said. Zero for a channel of a zone, whose
    /// notes are each told their whole pitch.
    #[must_use]
    pub fn channel_pitch(&self, channel: MidiChannel) -> Semitones {
        if self.manager_of(channel).is_some() {
            Semitones::new(0.0)
        } else {
            self.channel_voice().channel_pitch(channel)
        }
    }

    /// Tells every voice of the note `note` that its key now sounds `tune` from
    /// equal temperament.
    pub(super) fn tune_voices(&mut self, note: NoteId, tune: Semitones) {
        for i in 0..self.notes.len() {
            if self.notes[i].note == note {
                let id = self.notes[i].id;
                self.push(VoiceCommand::Tune { id, tune });
            }
        }
    }

    /// How far the key of the note `note`, which sounds, is from equal
    /// temperament.
    pub(super) fn note_tune(&self, note: NoteId) -> Semitones {
        self.universal()
            .note_tuning(note)
            .unwrap_or(Semitones::new(0.0))
    }

    /// Reads one Universal System Exclusive message the instrument heard
    /// ([`Reader`](tutti_universal_sysex::universal::Reader) says who it was
    /// for), and returns what to do and what to send back. The commands are
    /// valid until the next call.
    ///
    /// - **Master Volume and Balance** (M1 p.57) change the
    ///   [`master`](Self::master) levels, which the instrument applies to its output; no
    ///   command.
    /// - **Master Fine and Coarse Tuning** (CA-025) move every channel's pitch:
    ///   a [`VoiceCommand::Retune`] for each channel but the Rhythm Channels.
    /// - **General MIDI System On, Level 2 System On and System Off** (M1 p.52,
    ///   GM2 section 4.9): all
    ///   currently sounding notes mute ([`VoiceCommand::Cut`] for each voice, the releasing
    ///   ones too),
    ///   and the device returns to its initial status: each channel's
    ///   controllers back to their defaults ([`INITIAL_VALUES`], which is
    ///   RP-015's reset and more: volume 100, pan centre, no registered
    ///   parameter kept), the pedals up, the keys that are down forgotten, and the master
    ///   tuning, volume and balance sent to all devices back to their defaults (those sent to
    ///   this device's own ID are its knob's and stay). On
    ///   is General MIDI's initial status: every channel polyphonic (GM2 section
    ///   2.5), a wheel that spans 2 semitones (RP-003) and Channel 10 the Rhythm
    ///   Channel. Off is the instrument's
    ///   own mode, the
    ///   [`VoiceConfig::mode`], [`VoiceConfig::bend_range`] and
    ///   [`VoiceConfig::rhythm_channels`] it was built with. A [`VoiceCommand::Retune`] follows
    ///   for every channel.
    /// - **The MIDI Tuning Standard** (`08`; tables: [`Capacity`]): a Single Note
    ///   Tuning Change and a dump store into the tuning program they name (bank 0 when
    ///   the message has no bank byte); a real-time change (and Scale/Octave Tuning, per
    ///   channel mask) answers a [`VoiceCommand::Tune`] for each sounding note whose key now
    ///   sounds elsewhere, a non-real-time one and a dump tell no voice. A program or bank
    ///   the core has no room for is ignored and counted ([`losses`](Self::losses)).
    ///   A Bulk Tuning Dump Request for this device ([`VoiceConfig::device`]) or all devices
    ///   is answered by [`Response::reply`], the dump for the instrument to send.
    /// - **The effects, Controller Destination Setting and Key-Based Instrument
    ///   Control** are kept; a destination that moves a channel's pitch sends its
    ///   [`VoiceCommand::Retune`].
    /// - Identity Request and Reply are the device inquiry's (M1 p.40), a message
    ///   on a wire the instrument does not own: no command.
    pub fn apply_universal(&mut self, heard: Addressed) -> Response<'_> {
        self.begin();
        let response = self.receiver.receive_universal(heard);
        let reply = response.reply;
        self.received.extend_from_slice(response.events);
        self.carry_out();
        self.deliver();
        Response {
            commands: &self.out,
            reply,
        }
    }

    /// Stores `table` as tuning program `program` of `bank`, replacing what it
    /// stored, without changing a sounding note (the instrument's initial tunings,
    /// or a host's; the messages that store one are
    /// [`apply_universal`](Self::apply_universal)'s).
    ///
    /// # Errors
    ///
    /// [`NoSuchTuning`] when the core has no such bank or program
    /// ([`VoiceConfig::tuning`]); it is not counted, the caller has it.
    pub fn store_tuning(
        &mut self,
        bank: U7,
        program: U7,
        table: KeyTable,
    ) -> Result<(), NoSuchTuning> {
        self.receiver.set_table(bank, program, table)
    }

    /// The table of tuning program `program` of `bank`, if the core has it.
    #[must_use]
    pub fn tuning(&self, bank: U7, program: U7) -> Option<&KeyTable> {
        self.universal().tuning().table(bank, program)
    }

    /// What the core could not keep, cumulative: the tuning messages
    /// [refused](Losses::refused) for a bank or program it has no room for,
    /// which changed nothing (a dump, a Single Note Tuning Change, or a Tuning
    /// Bank or Program Select; MTS: such a message is ignored), and the per-note
    /// values and notes [evicted](Losses::evicted) from a full table
    /// ([`Receiver::losses`](tutti_general_midi::mpe::Receiver::losses)).
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.receiver.losses()
    }

    /// The Master Volume, Balance and Tuning the Universal messages set, for
    /// this device and for all of them (M1 p.57, CA-025). The tuning already
    /// moves the voices. The volume and the balance are the instrument's to
    /// apply to its output: the volume by General MIDI 2's law
    /// ([`tutti_general_midi::master::gain`]), the balance by the curve of
    /// [`tutti_general_midi::master::side_gains`].
    #[must_use]
    pub fn master(&self) -> &Master {
        self.universal().master()
    }
}
