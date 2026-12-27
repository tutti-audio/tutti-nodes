//! [`Index`]: what is worked out of a clip where it is made, so that a jump in it reads a
//! bounded number of its events.

use alloc::boxed::Box;
use alloc::vec::Vec;

use tutti_general_midi::receiver::Modes;
use tutti_general_midi::tutti_midi_receiver::ParserState;
use tutti_ump::{Message, Ump};
use tutti_universal_sysex::tuning::{Capacity, Count};

use crate::reading::{GROUPS, MESSAGE_STEPS, Reading, default_modes};

/// The steps between two checkpoints of a clip, at the least.
pub(crate) const CHECKPOINT_STEPS: usize = 1024;

/// The state of one Group at a checkpoint: what makes a new [`Reading`] the one that read up to
/// it.
pub(crate) struct GroupState {
    /// The receiver's chase.
    pub(crate) packets: Box<[Ump]>,
    pub(crate) parser: ParserState,
}

pub(crate) struct Checkpoint {
    /// How many of the clip's chased events are read.
    pub(crate) read: usize,
    /// One for each Group of [`Index::groups`], in order.
    pub(crate) groups: Box<[GroupState]>,
}

pub(crate) struct Index {
    /// The modes its checkpoints are read in: they hold for a player of these alone.
    pub(crate) modes: Modes,
    /// Bit `g`: the clip has a message of Group `g` that a chase reads.
    pub(crate) groups: u16,
    /// Bit `g`: the clip stores a tuning program on Group `g`.
    pub(crate) tuned: u16,
    pub(crate) checkpoints: Box<[Checkpoint]>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            modes: default_modes(),
            groups: 0,
            tuned: 0,
            checkpoints: Box::default(),
        }
    }
}

/// Where Group `group` stands among those of `groups`.
pub(crate) fn place(groups: u16, group: usize) -> usize {
    (groups & ((1 << group) - 1)).count_ones() as usize
}

fn group_of(packet: Ump) -> Option<usize> {
    packet.group().map(|group| usize::from(group.get()))
}

impl Index {
    /// Reads `chased`, the events of a clip that a chase reads, in `modes`. Allocates.
    pub(crate) fn new(chased: &[Ump], modes: Modes) -> Self {
        let groups = chased
            .iter()
            .filter_map(|&packet| group_of(packet))
            .fold(0_u16, |groups, group| groups | 1 << group);
        let (tuned, banks) = tunings(chased, modes);
        let checkpoints = checkpoints(chased, groups, banks, modes);
        Self {
            modes,
            groups,
            tuned,
            checkpoints,
        }
    }
}

/// Returns the Groups whose messages store a tuning program, and how many tuning banks the clip
/// names.
fn tunings(chased: &[Ump], modes: Modes) -> (u16, u8) {
    const ONE: Capacity = Capacity::new(Count::new(1).unwrap(), Count::new(1).unwrap());
    // The receivers translate the MIDI 1.0 messages: each keeps its Group's parser state.
    let mut readings: [Option<Reading>; GROUPS] = core::array::from_fn(|_| None);
    let (mut tuned, mut banks) = (0_u16, 1_u8);
    for &packet in chased {
        let Some(group) = group_of(packet) else {
            continue;
        };
        let reading = readings[group].get_or_insert_with(|| Reading::new(ONE, modes));
        if let Some((bank, _)) = reading.feed(packet).stored {
            tuned |= 1 << group;
            banks = banks.max(bank.get().saturating_add(1));
        }
        if let Ok(Message::Midi1ChannelVoice(address, _) | Message::Midi2ChannelVoice(address, _)) =
            packet.decode()
        {
            banks = banks.max(reading.tuning_bank(address.channel).get().saturating_add(1));
        }
    }
    (tuned, banks.min(128))
}

/// The checkpoints of `chased`: one each [`CHECKPOINT_STEPS`] steps at the least, and no oftener
/// than the steps it takes to restore the one before, so that together they take room in
/// proportion to the clip.
fn checkpoints(chased: &[Ump], groups: u16, banks: u8, modes: Modes) -> Box<[Checkpoint]> {
    let mut checkpoints = Vec::new();
    // A clip shorter than one spacing has none, and allocates no receiver.
    if chased.len() <= CHECKPOINT_STEPS / MESSAGE_STEPS {
        return checkpoints.into_boxed_slice();
    }
    let (Some(banks), Some(programs)) = (Count::new(banks), Count::new(128)) else {
        return checkpoints.into_boxed_slice();
    };
    let tuning = Capacity::new(banks, programs);
    let mut readings: Vec<Reading> = (0..groups.count_ones())
        .map(|_| Reading::new(tuning, modes))
        .collect();
    let (mut since, mut last) = (0_usize, 0);
    for (read, &packet) in (1..).zip(chased) {
        since += match group_of(packet) {
            Some(group) => readings[place(groups, group)].feed(packet).steps,
            None => 1,
        };
        if since < CHECKPOINT_STEPS.max(last)
            || read == chased.len()
            || readings.iter().any(Reading::is_receiving)
        {
            continue;
        }
        let states: Box<[GroupState]> = readings.iter().map(state).collect();
        since = 0;
        last = states.iter().map(|state| state.packets.len()).sum();
        checkpoints.push(Checkpoint {
            read,
            groups: states,
        });
    }
    checkpoints.into_boxed_slice()
}

fn state(reading: &Reading) -> GroupState {
    let mut packets = Vec::new();
    reading.receiver.chase(|packet| packets.push(packet));
    GroupState {
        packets: packets.into_boxed_slice(),
        parser: reading.receiver.parser_state(),
    }
}
