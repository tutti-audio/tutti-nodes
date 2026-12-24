//! What a [`ClipPlayer`](crate::ClipPlayer) does about the controllers across a jump: the status
//! the clip has given them by the new position, read by the General MIDI 2 receiver, and the
//! values that a receiver downstream has been moved to.

use alloc::boxed::Box;
use alloc::vec;
use core::num::NonZeroUsize;

use tutti_general_midi::receiver::{Config, Receiver};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, U14, channel_voice};
use tutti_ump::midi2::{BendValue, ChannelVoice, ControlValue};
use tutti_ump::translation::Translation;
use tutti_ump::{Address, Group, Message, Ump, byte_stream};
use tutti_units::Semitones;
use tutti_universal_sysex::tuning::{Capacity, Count};
use tutti_universal_sysex::{DeviceId, universal};

use crate::clip::ClipTimeline;

const GROUPS: usize = 16;
const CHANNELS: usize = 16;

/// The steps of a chase that a packet takes which completes a System Exclusive message; any
/// other takes one. Such a message can reset or retune every Channel of the receiver, tens of
/// times the work of a Control Change.
const MESSAGE_STEPS: usize = 64;

/// The controllers whose values are followed, each with its value in a receiver that was told
/// nothing: the pedals and switches first, then the continuous ones (General MIDI 2 section 3).
const TRACKED: [(u8, u8); 21] = [
    (64, 0),
    (65, 0),
    (66, 0),
    (67, 0),
    (68, 0),
    (69, 0),
    (1, 0),
    (7, 100),
    (10, 64),
    (11, 127),
    (5, 0),
    (71, 64),
    (72, 64),
    (73, 64),
    (74, 64),
    (75, 64),
    (76, 64),
    (77, 64),
    (78, 64),
    (91, 40),
    (93, 0),
];

/// The bits of the pedals and switches, the first six of [`TRACKED`], which are on from 64.
const SWITCHES: u32 = 0x3F;
/// The bits of the pedals that keep a note sounding past its Note Off: the damper (64),
/// Sostenuto (66) and Hold 2 (69).
const SUSTAINING: u32 = (1 << 0) | (1 << 2) | (1 << 5);
const BEND: u32 = 1 << 21;
const PRESSURE: u32 = 1 << 22;

/// What Reset All Controllers returns (RP-015), of what is followed: the damper, Portamento,
/// Sostenuto, Soft, Modulation, Expression, the bend and the pressure.
const RESET_BY_121: u32 =
    (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 6) | (1 << 9) | BEND | PRESSURE;

/// The MIDI 1.0 Pitch Bend of no bend.
const CENTER_BEND: U14 = U14::new(0x2000).unwrap();

/// The controllers that [`Moved::give_back`] leaves where they are.
#[derive(Clone, Copy)]
pub(crate) enum Keep<'a> {
    Nothing,
    /// Those moved here too, which the caller sets itself.
    MovedIn(&'a Moved),
    /// All but the pedals and switches.
    Continuous,
}

/// The controllers a receiver has off their initial values, for each Group and Channel.
pub(crate) struct Moved {
    bits: Box<[u32]>,
}

impl Moved {
    pub(crate) fn new() -> Self {
        Self {
            bits: vec![0; GROUPS * CHANNELS].into_boxed_slice(),
        }
    }

    pub(crate) fn is_clear(&self) -> bool {
        self.bits.iter().all(|&bits| bits == 0)
    }

    /// The most messages [`lift`](Self::lift) gives.
    pub(crate) const MOST_LIFTS: usize = GROUPS * CHANNELS * SUSTAINING.count_ones() as usize;

    /// Gives `emit` what lifts each pedal that is down and keeps notes sounding, and keeps what
    /// is moved as it is.
    pub(crate) fn lift(&self, midi1: bool, emit: &mut dyn FnMut(Ump) -> bool) {
        for (position, bits) in self.bits.iter().enumerate() {
            let down = bits & SUSTAINING;
            let Some(address) = address(position).filter(|_| down != 0) else {
                continue;
            };
            for (place, (number, value)) in TRACKED.into_iter().enumerate() {
                if down & (1 << place) == 0 {
                    continue;
                }
                if let Some(message) = returned(address, midi1, number, value) {
                    emit(message.into());
                }
            }
        }
    }

    /// Reads a packet that went to the receiver.
    pub(crate) fn sent(&mut self, packet: Ump) {
        let Ok(message) = packet.decode() else {
            return;
        };
        let (address, change) = match message {
            Message::Midi1ChannelVoice(address, voice) => (address, change1(voice)),
            Message::Midi2ChannelVoice(address, voice) => (address, change2(&voice)),
            _ => return,
        };
        let bits = &mut self.bits[index(address)];
        match change {
            Some(Change::Set(bit, true)) => *bits |= bit,
            Some(Change::Set(bit, false)) => *bits &= !bit,
            Some(Change::Reset) => *bits &= !RESET_BY_121,
            None => {}
        }
    }

    /// Sends what returns the moved controllers to their initial values, but those `keep`
    /// names; a pedal or a switch is lifted whatever it says. Each one `emit` takes is moved no longer. Returns how many it refused.
    pub(crate) fn give_back(
        &mut self,
        midi1: bool,
        keep: Keep<'_>,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) -> u64 {
        let mut refused = 0;
        for (position, bits) in self.bits.iter_mut().enumerate() {
            let kept = match keep {
                Keep::Nothing => 0,
                Keep::MovedIn(other) => other.bits[position],
                Keep::Continuous => u32::MAX,
            };
            let back = *bits & !(kept & !SWITCHES);
            if back == 0 {
                continue;
            }
            let Some(address) = address(position) else {
                continue;
            };
            let mut send = |bit: u32, message: Message| {
                if emit(message.into()) {
                    *bits &= !bit;
                } else {
                    refused += 1;
                }
            };
            for (place, (number, value)) in TRACKED.into_iter().enumerate() {
                let bit = 1 << place;
                if back & bit == 0 {
                    continue;
                }
                if let Some(message) = returned(address, midi1, number, value) {
                    send(bit, message);
                }
            }
            if back & BEND != 0 {
                let message = if midi1 {
                    Message::midi1(address, channel_voice::Message::PitchBend(CENTER_BEND))
                } else {
                    Message::midi2(address, ChannelVoice::PitchBend(BendValue::CENTER))
                };
                send(BEND, message);
            }
            if back & PRESSURE != 0 {
                let message = if midi1 {
                    Message::midi1(address, channel_voice::Message::ChannelPressure(U7::MIN))
                } else {
                    Message::midi2(address, ChannelVoice::ChannelPressure(ControlValue::MIN))
                };
                send(PRESSURE, message);
            }
        }
        refused
    }
}

/// The Control Change that returns controller `number` to `value`.
fn returned(address: Address, midi1: bool, number: u8, value: u8) -> Option<Message> {
    let (controller, value) = (ControllerNumber::new(number)?, U7::new(value)?);
    Some(if midi1 {
        let voice = channel_voice::Message::ControlChange { controller, value };
        Message::midi1(address, voice)
    } else {
        let voice = ChannelVoice::control_change(controller, value.into());
        Message::midi2(address, voice)
    })
}

enum Change {
    /// A bit, and whether its controller is now off its initial value.
    Set(u32, bool),
    Reset,
}

fn index(address: Address) -> usize {
    usize::from(address.group.get()) * CHANNELS + address.channel.index()
}

fn address(position: usize) -> Option<Address> {
    Some(Address {
        group: Group::new(u8::try_from(position / CHANNELS).ok()?)?,
        channel: MidiChannel::new(u8::try_from(position % CHANNELS).ok()?)?,
    })
}

fn controller(controller: ControllerNumber, value: u8) -> Option<Change> {
    if controller == ControllerNumber::RESET_ALL_CONTROLLERS {
        return Some(Change::Reset);
    }
    let place = TRACKED.iter().position(|t| t.0 == controller.get())?;
    let bit = 1 << place;
    let off_initial = if bit & SWITCHES != 0 {
        value >= 64
    } else {
        value != TRACKED[place].1
    };
    Some(Change::Set(bit, off_initial))
}

fn change1(voice: channel_voice::Message) -> Option<Change> {
    match voice {
        channel_voice::Message::ControlChange {
            controller: number,
            value,
        } => controller(number, value.get()),
        channel_voice::Message::PitchBend(bend) => Some(Change::Set(BEND, bend != CENTER_BEND)),
        channel_voice::Message::ChannelPressure(value) => {
            Some(Change::Set(PRESSURE, value != U7::MIN))
        }
        _ => None,
    }
}

fn change2(voice: &ChannelVoice) -> Option<Change> {
    match *voice {
        ChannelVoice::ControlChange {
            controller: number,
            value,
        } => controller(number, (value.get() >> 25) as u8),
        ChannelVoice::PitchBend(value) => Some(Change::Set(BEND, value != BendValue::CENTER)),
        ChannelVoice::ChannelPressure(value) => {
            Some(Change::Set(PRESSURE, value != ControlValue::MIN))
        }
        _ => None,
    }
}

/// The last Program Change of one Channel, with the Bank Selects of the MIDI 1.0 Protocol in
/// force for it and those that came after.
#[derive(Clone, Copy, Default)]
struct Selected {
    bank: [Option<Ump>; 2],
    used: [Option<Ump>; 2],
    program: Option<Ump>,
}

/// What the events of a clip up to a position have told the channels.
pub(crate) struct Chase {
    /// The General MIDI 2 receiver of one Group, fed those events.
    receiver: Box<Receiver<u32>>,
    reader: universal::Reader,
    group: Group,
    selected: Box<[Selected]>,
    /// The controllers that are off their initial values at the position.
    moved: Moved,
    /// How many of the clip's [`chased`](ClipTimeline::chased) events are read.
    read: usize,
}

impl Chase {
    pub(crate) fn new(group: Group) -> Self {
        // It plays no note: the room for one is what it takes at the least.
        const ONE: Capacity = Capacity::new(Count::new(1).unwrap(), Count::new(1).unwrap());
        let mut config = Config::new(NonZeroUsize::MIN, Semitones::new(48.0), ONE);
        // What a Rhythm Channel ignores is for the instrument downstream to say.
        config.recommended_ignores = false;
        Self {
            receiver: Box::new(Receiver::new(group, config)),
            reader: universal::Reader::new(group, DeviceId::DEFAULT),
            group,
            selected: vec![Selected::default(); GROUPS * CHANNELS].into_boxed_slice(),
            moved: Moved::new(),
            read: 0,
        }
    }

    /// Forgets what was read.
    pub(crate) fn forget(&mut self) {
        self.receiver.reset();
        self.reader.reset();
        self.selected.fill(Selected::default());
        self.moved.bits.fill(0);
        self.read = 0;
    }

    /// The controllers off their initial values at the position last read to.
    pub(crate) fn moved(&self) -> &Moved {
        &self.moved
    }

    /// Reads on towards the event `to` of `clip` while `steps` lasts, which it takes from: on from the last position, or from the start for one before it. Returns
    /// whether all before `to` are read. A loop wraps to one position every lap, and once there
    /// reads nothing.
    pub(crate) fn read_to(&mut self, clip: &ClipTimeline, to: usize, steps: &mut usize) -> bool {
        let chased = clip.chased();
        let end = chased.partition_point(|&place| (place as usize) < to);
        if end < self.read {
            self.forget();
        }
        while self.read < end && *steps > 0 {
            let taken = self.read_one(clip.packets()[chased[self.read] as usize].1);
            *steps = steps.saturating_sub(taken);
            self.read += 1;
        }
        self.read == end
    }

    /// Returns the steps `packet` took.
    fn read_one(&mut self, packet: Ump) -> usize {
        self.moved.sent(packet);
        match packet.decode() {
            Ok(Message::Midi1ChannelVoice(address, voice)) => {
                self.select(address, packet, voice);
                if address.group == self.group
                    && let Some(voice) = self.receiver.translate(address.channel, voice)
                {
                    self.receiver.receive(address.channel, voice, 0, |_| None);
                }
            }
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                if matches!(voice, ChannelVoice::ProgramChange { .. }) {
                    self.selected[index(address)] = Selected {
                        program: Some(packet),
                        ..Selected::default()
                    };
                }
                if address.group == self.group {
                    self.receiver.receive(address.channel, voice, 0, |_| None);
                }
            }
            _ => {
                if let Some(universal::Received::Message(heard)) = self.reader.push(packet) {
                    self.receiver.receive_universal(heard);
                    return MESSAGE_STEPS;
                }
            }
        }
        1
    }

    /// Keeps a MIDI 1.0 Bank Select or Program Change.
    fn select(&mut self, address: Address, packet: Ump, voice: channel_voice::Message) {
        let selected = &mut self.selected[index(address)];
        match voice {
            channel_voice::Message::ControlChange { controller, .. } => {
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

    /// Sends what tells a receiver the status at the position: the programs, then the General
    /// MIDI 2 chase, in the MIDI 1.0 Protocol when `midi1`. What `emit` takes is read into
    /// `sent`. Returns how many it refused.
    pub(crate) fn tell(
        &self,
        midi1: bool,
        sent: &mut Moved,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) -> u64 {
        let mut refused = 0;
        let mut send = |packet: Ump| {
            if emit(packet) {
                sent.sent(packet);
            } else {
                refused += 1;
            }
        };
        for selected in &self.selected {
            if let Some(program) = selected.program {
                selected.used.into_iter().flatten().for_each(&mut send);
                send(program);
            }
            // A Bank Select after the Program Change waits for the next one.
            for (now, used) in selected.bank.into_iter().zip(selected.used) {
                if now != used {
                    now.into_iter().for_each(&mut send);
                }
            }
        }
        self.receiver.chase(|packet| match packet.decode() {
            Ok(message @ Message::Midi2ChannelVoice(address, _)) if midi1 => {
                if let Ok(messages) = message.to_midi1(Translation::Default) {
                    messages
                        .filter_map(|bytes| {
                            byte_stream::parse_exact(address.group, bytes.as_slice())
                        })
                        .for_each(|message| send(Ump::from(message)));
                }
            }
            _ => send(packet),
        });
        refused
    }
}
