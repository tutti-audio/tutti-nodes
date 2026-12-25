//! [`Index`]: what is worked out of a clip where it is made, so that a jump in it reads a
//! bounded number of its events.

use alloc::boxed::Box;
use alloc::vec::Vec;

use tutti_general_midi::receiver::Touched;
use tutti_midi1::MidiChannel;
use tutti_midi1::parameter_number::{DataEntry, Rpn};
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_ump::receiver::ParserState;
use tutti_ump::{Group, Message, Ump};
use tutti_universal_sysex::tuning::{Capacity, Count};
use tutti_universal_sysex::{DeviceId, universal};

use crate::reading::{CHANNELS, GROUPS, Reading, Selected, stores};

/// The steps between two checkpoints of a clip, at the least.
pub(crate) const CHECKPOINT_STEPS: usize = 1024;

/// The state of one Group at a checkpoint: what makes a new [`Reading`] the one that read up to
/// it.
pub(crate) struct GroupState {
    /// The receiver's chase.
    pub(crate) packets: Box<[Ump]>,
    pub(crate) parser: ParserState,
    pub(crate) selected: [Selected; CHANNELS],
}

pub(crate) struct Checkpoint {
    /// How many of the clip's chased events are read.
    pub(crate) read: usize,
    /// One for each Group of [`Index::groups`], in order.
    pub(crate) groups: Box<[GroupState]>,
}

#[derive(Default)]
pub(crate) struct Index {
    /// Bit `g`: the clip has a message of Group `g` that a chase reads.
    pub(crate) groups: u16,
    /// What the clip's messages of each Group set.
    pub(crate) touched: Box<[Touched; GROUPS]>,
    pub(crate) checkpoints: Box<[Checkpoint]>,
}

/// Where Group `group` stands among those of `groups`.
pub(crate) fn place(groups: u16, group: usize) -> usize {
    (groups & ((1 << group) - 1)).count_ones() as usize
}

fn group_of(packet: Ump) -> Option<usize> {
    packet.group().map(|group| usize::from(group.get()))
}

impl Index {
    /// Reads `chased`, the events of a clip that a chase reads. Allocates.
    pub(crate) fn new(chased: &[Ump]) -> Self {
        let groups = chased
            .iter()
            .filter_map(|&packet| group_of(packet))
            .fold(0_u16, |groups, group| groups | 1 << group);
        let mut touched = Box::new([Touched::default(); GROUPS]);
        let banks = record(chased, &mut touched);
        let checkpoints = checkpoints(chased, groups, banks);
        Self {
            groups,
            touched,
            checkpoints,
        }
    }
}

/// Records what each Group's messages set in `touched`, and returns the tuning banks they name.
fn record(chased: &[Ump], touched: &mut [Touched; GROUPS]) -> u8 {
    const ONE: Capacity = Capacity::new(Count::new(1).unwrap(), Count::new(1).unwrap());
    // The receivers translate the MIDI 1.0 messages: each keeps its Group's parser state.
    let mut translators: [Option<Reading>; GROUPS] = core::array::from_fn(|_| None);
    let mut readers: Vec<universal::Reader> = (0..16)
        .filter_map(Group::new)
        .map(|group| universal::Reader::new(group, DeviceId::DEFAULT))
        .collect();
    let mut banks = 1;
    for &packet in chased {
        let Some(group) = group_of(packet) else {
            continue;
        };
        let mut voice = |touched: &mut Touched, channel: MidiChannel, voice: ChannelVoice| {
            if let ChannelVoice::RegisteredController { controller, value } = voice
                && controller == Rpn::TUNING_BANK_SELECT
            {
                banks = banks.max(bank_of(value).saturating_add(1));
            }
            touched.record(channel, &voice);
        };
        match packet.decode() {
            Ok(Message::Midi1ChannelVoice(address, message)) => {
                let reading = translators[group].get_or_insert_with(|| Reading::new(ONE));
                if let Some(translated) = reading.receiver.translate(address.channel, message) {
                    voice(&mut touched[group], address.channel, translated);
                }
            }
            Ok(Message::Midi2ChannelVoice(address, message)) => {
                voice(&mut touched[group], address.channel, message);
            }
            _ => {
                if let Some(reader) = readers.get_mut(group)
                    && let Some(universal::Received::Message(heard)) = reader.push(packet)
                {
                    if let Some((bank, _)) = stores(&heard.message) {
                        banks = banks.max(bank.get().saturating_add(1));
                    }
                    touched[group].record_universal(DeviceId::DEFAULT, &heard);
                }
            }
        }
    }
    banks.min(128)
}

/// The bank a Tuning Bank Select of `value` names: its top 7 bits (M2-104 section 7.4.7.1).
fn bank_of(value: ControlValue) -> u8 {
    DataEntry::from(value).msb().get()
}

/// The checkpoints of `chased`: one each [`CHECKPOINT_STEPS`] steps at the least, and no oftener
/// than the steps it takes to restore the one before, so that together they take room in
/// proportion to the clip.
fn checkpoints(chased: &[Ump], groups: u16, banks: u8) -> Box<[Checkpoint]> {
    let mut checkpoints = Vec::new();
    // A clip shorter than one spacing has none, and allocates no receiver.
    if chased.len() <= CHECKPOINT_STEPS / crate::reading::MESSAGE_STEPS {
        return checkpoints.into_boxed_slice();
    }
    let (Some(banks), Some(programs)) = (Count::new(banks), Count::new(128)) else {
        return checkpoints.into_boxed_slice();
    };
    let tuning = Capacity::new(banks, programs);
    let mut readings: Vec<Reading> = (0..groups.count_ones())
        .map(|_| Reading::new(tuning))
        .collect();
    let (mut since, mut last) = (0_usize, 0);
    for (read, &packet) in (1..).zip(chased) {
        since += match group_of(packet) {
            Some(group) => readings[place(groups, group)].feed(packet),
            None => 1,
        };
        if since < CHECKPOINT_STEPS.max(last)
            || read == chased.len()
            || readings.iter().any(Reading::is_receiving)
        {
            continue;
        }
        let states: Box<[GroupState]> = (0..GROUPS)
            .filter(|group| groups & (1 << group) != 0)
            .zip(&readings)
            .map(|(group, reading)| state(reading, group))
            .collect();
        since = 0;
        last = states.iter().map(|state| state.packets.len()).sum();
        checkpoints.push(Checkpoint {
            read,
            groups: states,
        });
    }
    checkpoints.into_boxed_slice()
}

fn state(reading: &Reading, group: usize) -> GroupState {
    let mut packets = Vec::new();
    let group = u8::try_from(group).ok().and_then(Group::new);
    reading
        .receiver
        .chase(|packet| packets.extend(group.map(|group| of_group(packet, group))));
    GroupState {
        packets: packets.into_boxed_slice(),
        parser: reading.parser_state(),
        selected: reading.selected,
    }
}

/// `packet`, of Group `group`: a chase of a receiver is of the first Group.
pub(crate) fn of_group(packet: Ump, group: Group) -> Ump {
    match packet.decode() {
        Ok(Message::Midi2ChannelVoice(mut address, voice)) => {
            address.group = group;
            Ump::from(Message::Midi2ChannelVoice(address, voice))
        }
        Ok(Message::SysEx7(_, part)) => Ump::from(Message::SysEx7(group, part)),
        _ => packet,
    }
}

const _: () = assert!(CHANNELS == 16);
