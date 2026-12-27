//! [`Reading`]: what a clip's events up to a place tell one Group's General MIDI 2 MPE receiver.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use tutti_general_midi::mpe::Receiver;
use tutti_general_midi::receiver::{Config, GeneralMidi, Level2, Modes};
use tutti_midi_receiver::ChannelSettings;
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::{Group, Message, Ump};
use tutti_units::Losses;
use tutti_universal_sysex::tuning::Capacity;
use tutti_universal_sysex::{DeviceId, universal};

pub(crate) const GROUPS: usize = 16;

/// The steps of a chase that a packet takes which completes a System Exclusive message; any
/// other takes one. Such a message can reset or retune every Channel of the receiver, tens of
/// times the work of a Control Change.
pub(crate) const MESSAGE_STEPS: usize = 64;

/// The modes a clip is read in where an app names none: a General MIDI 2 device and nothing
/// else. What a Rhythm Channel ignores is for the instrument downstream to say.
pub(crate) const fn default_modes() -> Modes {
    let level = Level2::new().with_recommended_ignores(false);
    Modes::GeneralMidi(GeneralMidi::Level2(level))
}

/// The configuration of a receiver that reads a clip in `modes`, with room for `tuning`.
pub(crate) fn config(tuning: Capacity, modes: Modes) -> Config {
    // It plays no note: the room for one is what it takes at the least. A clip's SoundFont
    // generators are NRPNs, which are chased as any setting.
    let bend = ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity();
    Config::new(NonZeroUsize::MIN, bend, tuning)
        .with_modes(modes)
        .with_nrpn()
}

/// What reading one packet took.
pub(crate) struct Read {
    /// The steps of the chase it counts as.
    pub(crate) steps: usize,
    /// The tuning bank and program it stored into.
    pub(crate) stored: Option<(U7, U7)>,
}

/// One Group's receiver.
pub(crate) struct Reading {
    pub(crate) receiver: Box<Receiver<u32>>,
    /// A reader of each Group's System Exclusive messages.
    readers: Vec<universal::Reader>,
}

impl Reading {
    /// Allocates.
    pub(crate) fn new(tuning: Capacity, modes: Modes) -> Self {
        Self {
            receiver: Box::new(Receiver::new(Group::MIN, config(tuning, modes))),
            readers: (0..16)
                .filter_map(Group::new)
                .map(|group| universal::Reader::new(group, DeviceId::DEFAULT))
                .collect(),
        }
    }

    /// Back to what a new one is.
    pub(crate) fn reset(&mut self) {
        self.receiver.reset();
        // A reset keeps the tuning programs.
        self.receiver.clear_tunings();
        self.readers.iter_mut().for_each(universal::Reader::reset);
    }

    /// Whether a System Exclusive message is part way through.
    pub(crate) fn is_receiving(&self) -> bool {
        self.readers.iter().any(universal::Reader::is_receiving)
    }

    /// What the receiver refused and the readers could not deliver.
    pub(crate) fn losses(&self) -> Losses {
        let mut losses = self.receiver.losses();
        for reader in &self.readers {
            losses += reader.losses();
        }
        losses
    }

    /// The tuning bank `channel` has selected.
    pub(crate) fn tuning_bank(&self, channel: MidiChannel) -> U7 {
        let universal = self.receiver.general_midi().universal_receiver();
        let settings = universal.channel_voice_receiver().channel(channel);
        settings.tuning_bank()
    }

    /// Reads one packet of the Group being read.
    pub(crate) fn feed(&mut self, packet: Ump) -> Read {
        let mut read = Read {
            steps: 1,
            stored: None,
        };
        match packet.decode() {
            Ok(Message::Midi1ChannelVoice(address, voice)) => {
                if let Some(voice) = self.receiver.translate(address.channel, voice) {
                    self.receiver.receive(address.channel, voice, 0, |_| None);
                }
            }
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                self.receiver.receive(address.channel, voice, 0, |_| None);
            }
            _ => {
                let reader = packet
                    .group()
                    .and_then(|group| self.readers.get_mut(usize::from(group.get())));
                if let Some(universal::Received::Message(heard)) =
                    reader.and_then(|reader| reader.push(packet))
                {
                    read.stored = heard.message.stored_tuning();
                    read.steps = MESSAGE_STEPS;
                    self.receiver.receive_universal(heard);
                }
            }
        }
        read
    }
}
