//! [`Pedals`]: the pedals a stream left down that keep notes sounding.

use alloc::boxed::Box;
use alloc::vec;

use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, channel_voice, system};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Group, Message, Ump};

const GROUPS: usize = 16;
const CHANNELS: usize = 16;

/// The pedals that keep a note sounding past its Note Off: the damper (CC 64), Sostenuto
/// (CC 66) and Hold 2 (CC 69). Legato Footswitch (CC 68) makes a Channel play one note at a time
/// and keeps none.
const SUSTAINING: [ControllerNumber; 3] = [
    ControllerNumber::DAMPER_PEDAL,
    ControllerNumber::SOSTENUTO,
    ControllerNumber::HOLD_2,
];

/// How far a pedal's protocol bit is above its down bit.
const MIDI2: u8 = 3;

/// The pedals a stream of packets left down, for each Group and Channel, and the protocol each
/// was last pressed in.
#[derive(Debug)]
pub(crate) struct Pedals {
    /// For each Channel of each Group, a down bit and a protocol bit for each of [`SUSTAINING`].
    down: Box<[u8]>,
}

impl Pedals {
    /// The most messages [`lift`](Self::lift) gives.
    pub(crate) const MOST_LIFTS: usize = GROUPS * CHANNELS * SUSTAINING.len();

    pub(crate) fn new() -> Self {
        Self {
            down: vec![0; GROUPS * CHANNELS].into_boxed_slice(),
        }
    }

    /// Reads a packet that went out.
    pub(crate) fn sent(&mut self, packet: Ump) {
        let Ok(message) = packet.decode() else {
            return;
        };
        let (address, controller, on, midi2) = match message {
            Message::Midi1ChannelVoice(
                address,
                channel_voice::Message::ControlChange { controller, value },
            ) => (address, controller, value.get() >= 64, false),
            Message::Midi2ChannelVoice(
                address,
                ChannelVoice::ControlChange { controller, value },
            ) => (address, controller, value.get() >= 1 << 31, true),
            Message::System(group, system::Message::RealTime(system::RealTime::Reset)) => {
                let first = usize::from(group.get()) * CHANNELS;
                if let Some(channels) = self.down.get_mut(first..first + CHANNELS) {
                    channels.fill(0);
                }
                return;
            }
            _ => return,
        };
        let channel = usize::from(address.group.get()) * CHANNELS + address.channel.index();
        let Some(bits) = self.down.get_mut(channel) else {
            return;
        };
        if controller == ControllerNumber::RESET_ALL_CONTROLLERS {
            // RP-015 names the damper and Sostenuto. A Hold 2 is lifted again, which does no harm.
            for (place, pedal) in SUSTAINING.into_iter().enumerate() {
                if pedal != ControllerNumber::HOLD_2 {
                    *bits &= !(1 << place);
                }
            }
            return;
        }
        let Some(place) = SUSTAINING.iter().position(|&pedal| pedal == controller) else {
            return;
        };
        let protocol = 1 << (place as u8 + MIDI2);
        *bits = *bits & !(1 << place) & !protocol;
        if on {
            *bits |= 1 << place;
            if midi2 {
                *bits |= protocol;
            }
        }
    }

    /// Gives `emit` what lifts each pedal that is down, a Control Change of value 0 in the
    /// protocol it was pressed in, and changes nothing.
    pub(crate) fn lift(&self, emit: &mut dyn FnMut(Ump) -> bool) {
        for (position, &bits) in self.down.iter().enumerate() {
            if bits == 0 {
                continue;
            }
            let Some(address) = address(position) else {
                continue;
            };
            for (place, controller) in SUSTAINING.into_iter().enumerate() {
                if bits & (1 << place) == 0 {
                    continue;
                }
                let message = if bits & (1 << (place as u8 + MIDI2)) == 0 {
                    let value = U7::MIN;
                    let voice = channel_voice::Message::ControlChange { controller, value };
                    Message::midi1(address, voice)
                } else {
                    let voice = ChannelVoice::control_change(controller, U7::MIN.into());
                    Message::midi2(address, voice)
                };
                emit(message.into());
            }
        }
    }
}

fn address(position: usize) -> Option<Address> {
    Some(Address {
        group: Group::new(u8::try_from(position / CHANNELS).ok()?)?,
        channel: MidiChannel::new(u8::try_from(position % CHANNELS).ok()?)?,
    })
}
