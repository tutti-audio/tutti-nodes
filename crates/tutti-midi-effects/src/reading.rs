//! [`Reading`]: what a clip's events up to a place tell one Group's General MIDI 2 receiver.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use tutti_general_midi::receiver::{Config, Receiver};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, channel_voice};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::receiver::ParserState;
use tutti_ump::{Address, Group, Message, Ump, soundfont_nrpn};
use tutti_units::{Losses, Semitones};
use tutti_universal_sysex::tuning::{Capacity, KeyTable, NonRealTime, RealTime};
use tutti_universal_sysex::{DeviceId, Universal, universal};

pub(crate) const GROUPS: usize = 16;
pub(crate) const CHANNELS: usize = 16;

/// The steps of a chase that a packet takes which completes a System Exclusive message; any
/// other takes one. Such a message can reset or retune every Channel of the receiver, tens of
/// times the work of a Control Change.
pub(crate) const MESSAGE_STEPS: usize = 64;

/// The configuration of a receiver that reads a clip, with room for `tuning`.
pub(crate) fn config(tuning: Capacity) -> Config {
    // It plays no note: the room for one is what it takes at the least.
    let mut config = Config::new(NonZeroUsize::MIN, Semitones::new(48.0), tuning);
    // What a Rhythm Channel ignores is for the instrument downstream to say.
    config.recommended_ignores = false;
    config
}

/// The last Program Change of one Channel, with the Bank Selects of the MIDI 1.0 Protocol in
/// force for it and those that came after.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Selected {
    bank: [Option<Ump>; 2],
    used: [Option<Ump>; 2],
    program: Option<Ump>,
    /// The two Control Changes that last selected a parameter for Data Entry, and whether it is
    /// a registered one.
    parameter: [Option<Ump>; 2],
    registered: bool,
    /// The last Data Entry LSB.
    data_lsb: Option<Ump>,
}

impl Selected {
    /// The messages that select the parameter Data Entry goes to, if one was.
    pub(crate) fn parameter(&self) -> impl Iterator<Item = Ump> {
        self.parameter.into_iter().flatten()
    }

    /// Where a SoundFont generator is selected, the last Data Entry LSB: it goes with the next
    /// MSB of the generator (SoundFont 2.04 section 9.6.3), and a chase leaves another.
    pub(crate) fn generator_data_lsb(&self) -> Option<Ump> {
        let msb = self.parameter[0].filter(|_| !self.registered)?;
        let Ok(Message::Midi1ChannelVoice(
            address,
            channel_voice::Message::ControlChange { value, .. },
        )) = msb.decode()
        else {
            return None;
        };
        if value != soundfont_nrpn::BANK {
            return None;
        }
        self.data_lsb.or_else(|| {
            let controller = ControllerNumber::DATA_ENTRY_LSB;
            let value = U7::MIN;
            let change = channel_voice::Message::ControlChange { controller, value };
            Some(Ump::from(Message::midi1(address, change)))
        })
    }

    /// The messages that select the Channel's program, in the order to send them.
    pub(crate) fn messages(&self) -> impl Iterator<Item = Ump> {
        let used = self.program.map(|_| self.used).unwrap_or_default();
        // A Bank Select after the Program Change waits for the next one.
        let waiting = [0, 1].map(|half| {
            let now = self.bank[half];
            now.filter(|_| now != self.used[half])
        });
        used.into_iter()
            .chain([self.program])
            .chain(waiting)
            .flatten()
    }
}

/// One Group's receiver, what a chase of it takes and what it was told to store.
pub(crate) struct Reading {
    pub(crate) receiver: Box<Receiver<u32>>,
    /// A reader of each Group's System Exclusive messages.
    readers: Vec<universal::Reader>,
    pub(crate) selected: [Selected; CHANNELS],
    /// The tuning programs the receiver was told to store since it was last as new.
    stored: Box<[bool]>,
}

impl Reading {
    /// Allocates.
    pub(crate) fn new(tuning: Capacity) -> Self {
        let programs = usize::from(tuning.banks().get()) * usize::from(tuning.programs().get());
        Self {
            receiver: Box::new(Receiver::new(Group::MIN, config(tuning))),
            readers: (0..16)
                .filter_map(Group::new)
                .map(|group| universal::Reader::new(group, DeviceId::DEFAULT))
                .collect(),
            selected: [Selected::default(); CHANNELS],
            stored: vec![false; programs].into_boxed_slice(),
        }
    }

    /// Back to what a new one is.
    pub(crate) fn reset(&mut self) {
        self.receiver.reset();
        self.readers.iter_mut().for_each(universal::Reader::reset);
        self.selected = [Selected::default(); CHANNELS];
        // A reset keeps the tuning programs: they go back one by one.
        let programs = usize::from(self.receiver.config().tuning.programs().get());
        for (place, stored) in self.stored.iter_mut().enumerate() {
            if core::mem::take(stored)
                && let (Ok(bank), Ok(program)) = (
                    u8::try_from(place / programs),
                    u8::try_from(place % programs),
                )
                && let (Some(bank), Some(program)) = (U7::new(bank), U7::new(program))
            {
                // The place is one there is room for.
                let _ = self
                    .receiver
                    .set_table(bank, program, KeyTable::equal_temperament());
            }
        }
    }

    /// Whether a System Exclusive message is part way through.
    pub(crate) fn is_receiving(&self) -> bool {
        self.readers.iter().any(universal::Reader::is_receiving)
    }

    /// What the receiver refused and the readers could not deliver.
    pub(crate) fn losses(&self) -> Losses {
        let mut losses = self.receiver.losses();
        for reader in &self.readers {
            losses += reader.dropped();
        }
        losses
    }

    pub(crate) fn parser_state(&self) -> ParserState {
        self.receiver.parser_state()
    }

    /// Reads one packet of the Group being read, and returns the steps it took.
    pub(crate) fn feed(&mut self, packet: Ump) -> usize {
        match packet.decode() {
            Ok(Message::Midi1ChannelVoice(address, voice)) => {
                self.select(address, packet, voice);
                if let Some(voice) = self.receiver.translate(address.channel, voice) {
                    self.receiver.receive(address.channel, voice, 0, |_| None);
                }
            }
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                if matches!(voice, ChannelVoice::ProgramChange { .. }) {
                    let selected = &mut self.selected[address.channel.index()];
                    *selected = Selected {
                        program: Some(packet),
                        parameter: selected.parameter,
                        registered: selected.registered,
                        data_lsb: selected.data_lsb,
                        ..Selected::default()
                    };
                }
                self.receiver.receive(address.channel, voice, 0, |_| None);
            }
            _ => {
                let Some(reader) = packet
                    .group()
                    .and_then(|group| self.readers.get_mut(usize::from(group.get())))
                else {
                    return 1;
                };
                if let Some(universal::Received::Message(heard)) = reader.push(packet) {
                    if let Some((bank, program)) = stores(&heard.message) {
                        self.mark(bank, program);
                    }
                    self.receiver.receive_universal(heard);
                    return MESSAGE_STEPS;
                }
            }
        }
        1
    }

    /// Whether the receiver was told to store `program` of `bank` since it was last as new.
    pub(crate) fn has_stored(&self, bank: U7, program: U7) -> bool {
        let programs = usize::from(self.receiver.config().tuning.programs().get());
        usize::from(program.get()) < programs
            && self
                .stored
                .get(usize::from(bank.get()) * programs + usize::from(program.get()))
                .copied()
                .unwrap_or(false)
    }

    fn mark(&mut self, bank: U7, program: U7) {
        let programs = usize::from(self.receiver.config().tuning.programs().get());
        if usize::from(program.get()) < programs
            && let Some(stored) = self
                .stored
                .get_mut(usize::from(bank.get()) * programs + usize::from(program.get()))
        {
            *stored = true;
        }
    }

    /// Keeps a MIDI 1.0 Bank Select or Program Change.
    fn select(&mut self, address: Address, packet: Ump, voice: channel_voice::Message) {
        let selected = &mut self.selected[address.channel.index()];
        match voice {
            channel_voice::Message::ControlChange { controller, .. } => {
                // 101 and 100 select a registered parameter, 99 and 98 an assignable one.
                if let 98..=101 = controller.get() {
                    let registered = controller.get() >= 100;
                    if registered != selected.registered {
                        selected.parameter = [None; 2];
                        selected.registered = registered;
                    }
                    selected.parameter[usize::from(controller.get() % 2 == 0)] = Some(packet);
                }
                if controller == ControllerNumber::DATA_ENTRY_LSB {
                    selected.data_lsb = Some(packet);
                } else if controller == ControllerNumber::RESET_ALL_CONTROLLERS {
                    // RP-015 selects no parameter.
                    selected.parameter = [None; 2];
                    selected.data_lsb = None;
                }
                if controller == ControllerNumber::BANK_SELECT {
                    selected.bank[0] = Some(packet);
                } else if Some(controller) == ControllerNumber::BANK_SELECT.lsb() {
                    selected.bank[1] = Some(packet);
                }
            }
            channel_voice::Message::ProgramChange { .. } => {
                selected.used = selected.bank;
                selected.program = Some(packet);
            }
            _ => {}
        }
    }

    /// The tuning bank and program each Channel has selected, and program 0 of bank 0, which a
    /// System message gives every Channel.
    pub(crate) fn selected_tunings(&self) -> [(U7, U7); CHANNELS + 1] {
        let voice = self.receiver.universal_receiver().channel_voice_receiver();
        let mut tunings = [(U7::MIN, U7::MIN); CHANNELS + 1];
        for (channel, tuning) in MidiChannel::all().zip(&mut tunings) {
            let state = voice.channel(channel);
            *tuning = (state.tuning_bank(), state.tuning_program());
        }
        tunings
    }
}

/// The tuning bank and program `message` stores into.
pub(crate) fn stores(message: &Universal) -> Option<(U7, U7)> {
    match message {
        Universal::NonRealTime(universal::NonRealTime::MidiTuningStandard(message)) => {
            match message {
                NonRealTime::BulkDumpReply { program, .. } => Some((U7::MIN, *program)),
                NonRealTime::KeyBasedTuningDump { bank, program, .. }
                | NonRealTime::ScaleOctaveTuningDump1Byte { bank, program, .. }
                | NonRealTime::ScaleOctaveTuningDump2Byte { bank, program, .. } => {
                    Some((*bank, *program))
                }
                NonRealTime::SingleNoteTuningChangeWithBank(change) => {
                    Some((change.bank, change.program))
                }
                NonRealTime::BulkTuningDumpRequest { .. }
                | NonRealTime::BulkTuningDumpRequestBank { .. }
                | NonRealTime::ScaleOctaveTuning1Byte(_)
                | NonRealTime::ScaleOctaveTuning2Byte(_) => None,
            }
        }
        Universal::RealTime(universal::RealTime::MidiTuningStandard(message)) => match message {
            RealTime::NoteChange { program, .. } => Some((U7::MIN, *program)),
            RealTime::SingleNoteTuningChangeWithBank(change) => Some((change.bank, change.program)),
            RealTime::ScaleOctaveTuning1Byte(_) | RealTime::ScaleOctaveTuning2Byte(_) => None,
        },
        _ => None,
    }
}
