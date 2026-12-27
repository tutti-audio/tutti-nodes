//! What a voice keeps of the device is what a fresh reading gives, whatever was sent.

use core::num::NonZeroUsize;

use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::parameter_number::Rpn;
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::midi2::{
    Attribute, BendValue, ChannelVoice, ControlValue, PerNoteManagement, Pitch,
    RegisteredPerNoteController, Velocity,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::{Group, sysex7};
use tutti_universal_sysex::DeviceId;
use tutti_universal_sysex::universal::{Reader, Received};

use super::{Device, Read};

/// A linear congruential generator, so that every run sends the same messages.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        // Under `bound`, so it fits.
        ((self.0 >> 33) % u64::from(bound)) as u32
    }

    /// The least, the centre, the most or any value.
    fn value(&mut self) -> u32 {
        match self.below(4) {
            0 => 0,
            1 => 0x8000_0000,
            2 => u32::MAX,
            _ => self.below(u32::MAX),
        }
    }
}

/// The channels and keys the messages are of: few, so that they meet.
const CHANNELS: u32 = 5;
const KEYS: u32 = 4;
/// The voices read, as many as are kept sounding.
const VOICES: usize = 24;

struct Voice {
    channel: MidiChannel,
    key: NoteNumber,
    note: Option<u32>,
    read: Option<Read>,
}

fn channel(random: &mut Random) -> MidiChannel {
    MidiChannel::new(random.below(CHANNELS) as u8).expect("a channel")
}

fn key(random: &mut Random) -> NoteNumber {
    NoteNumber::new(60 + random.below(KEYS) as u8).expect("a key")
}

fn message(random: &mut Random) -> ChannelVoice {
    let note = key(random);
    let value = ControlValue::new(random.value());
    let rpn = |bank, index| Rpn::new(bank, U7::new(index).expect("seven bits"));
    match random.below(12) {
        0 => ChannelVoice::NoteOff {
            note,
            velocity: Velocity::CENTER,
            attribute: Attribute::NoAttributeData,
        },
        1 => ChannelVoice::PitchBend(BendValue::new(random.value())),
        2 => ChannelVoice::ChannelPressure(value),
        3 => ChannelVoice::PolyPressure { note, value },
        4 => ChannelVoice::PerNotePitchBend {
            note,
            value: BendValue::new(random.value()),
        },
        5 => ChannelVoice::RegisteredPerNoteController {
            note,
            controller: MaybeReserved::Value(
                [
                    RegisteredPerNoteController::Pitch7_25,
                    RegisteredPerNoteController::SoundController5,
                    RegisteredPerNoteController::Volume,
                ][random.below(3) as usize],
            ),
            value,
        },
        6 => ChannelVoice::PerNoteManagement {
            note,
            management: [
                PerNoteManagement::Detach,
                PerNoteManagement::Reset,
                PerNoteManagement::DetachAndReset,
            ][random.below(3) as usize],
        },
        // Sensitivities, the tunings, MPE's configuration and the per-note sensitivity.
        7 => ChannelVoice::RegisteredController {
            controller: rpn(U7::MIN, [0, 1, 2, 6, 7][random.below(5) as usize]),
            value: ControlValue::new(random.below(5) << 25),
        },
        8 => {
            let numbers = [1, 6, 38, 64, 74, 96, 100, 101, 121, 123, 120, 126];
            let number = numbers[random.below(numbers.len() as u32) as usize];
            ChannelVoice::ControlChange {
                controller: ControllerNumber::new(number).expect("a controller"),
                value,
            }
        }
        // More of the messages a zone's notes move by.
        9 => ChannelVoice::ControlChange {
            controller: ControllerNumber::SOUND_CONTROLLER_5,
            value,
        },
        10 => ChannelVoice::PitchBend(BendValue::new(random.value())),
        _ => ChannelVoice::ChannelPressure(value),
    }
}

/// A retune of one key, Master Coarse Tuning, Scale/Octave Tuning, or a Controller Destination
/// Setting that has Channel Pressure or a controller move the pitch.
fn universal(random: &mut Random) -> Vec<u8> {
    let key = 60 + random.below(KEYS) as u8;
    let near = 58 + random.below(8) as u8;
    let on = random.below(CHANNELS) as u8;
    match random.below(5) {
        0 => vec![0xF0, 0x7F, 0x7F, 0x08, 0x02, 0, 1, key, near, 0, 0, 0xF7],
        1 => vec![0xF0, 0x7F, 0x7F, 0x04, 0x04, 0, 0x3E + on, 0xF7],
        2 => {
            let mut bytes = vec![0xF0, 0x7F, 0x7F, 0x08, 0x08, 0x03, 0x7F, 0x7F];
            bytes.extend((0..12).map(|_| 0x3E + random.below(5) as u8));
            bytes.push(0xF7);
            bytes
        }
        3 => vec![0xF0, 0x7F, 0x7F, 0x09, 0x01, on, 0x00, 0x40 + on, 0xF7],
        _ => vec![0xF0, 0x7F, 0x7F, 0x09, 0x03, on, 1, 0x00, 0x40 + on, 0xF7],
    }
}

#[test]
fn what_a_voice_has_read_is_what_a_fresh_reading_gives() {
    for seed in 1..=8 {
        let mut random = Random(seed);
        let notes = NonZeroUsize::new(VOICES).expect("some");
        let mut device = Device::new(Group::MIN, DeviceId::DEFAULT, notes, None, None);
        let mut reader = Reader::new(Group::MIN, DeviceId::DEFAULT);
        // A voice no note is kept for, such as one a controller started.
        let mut voices = vec![Voice {
            channel: MidiChannel::MIN,
            key: key(&mut random),
            note: None,
            read: None,
        }];
        let mut moved = 0;
        for step in 0..1_500 {
            let mut sent = String::new();
            match random.below(40) {
                0..=7 => {
                    let (channel, key) = (channel(&mut random), key(&mut random));
                    let attribute = if random.below(4) == 0 {
                        Attribute::Pitch7_9(Pitch::from(key))
                    } else {
                        Attribute::NoAttributeData
                    };
                    let on = ChannelVoice::NoteOn {
                        note: key,
                        velocity: Velocity::CENTER,
                        attribute,
                    };
                    let sounding = voices.iter().filter_map(|voice| voice.note);
                    let note = device.note_on(channel, on, sounding);
                    let voice = Voice {
                        channel,
                        key,
                        note,
                        read: None,
                    };
                    if voices.len() < VOICES {
                        voices.push(voice);
                    } else {
                        let at = 1 + random.below(VOICES as u32 - 1) as usize;
                        voices[at] = voice;
                    }
                }
                8 => {
                    device.turn_voices_off();
                }
                9 if random.below(4) == 0 => {
                    device.system_reset();
                    sent = "System Reset".into();
                }
                10..=14 => {
                    let bytes = universal(&mut random);
                    sent = format!("{bytes:02X?}");
                    let message = sysex7::Message::try_from(&bytes[..]).expect("SysEx");
                    for packet in message.packets(Group::MIN) {
                        if let Some(Received::Message(heard)) = reader.push(packet) {
                            device.receive_universal(heard);
                        }
                    }
                }
                _ => {
                    let (channel, message) = (channel(&mut random), message(&mut random));
                    sent = format!("{channel:?} {message:?}");
                    let _ = device.receive(channel, message);
                }
            }
            for (at, voice) in voices.iter_mut().enumerate() {
                let before = voice.read;
                let read = device.read_again(&mut voice.read, voice.channel, voice.key, voice.note);
                let tuning = device.tuning(voice.channel, voice.key, voice.note);
                let zoned = voice.note.and_then(|id| device.zoned(id));
                assert_eq!(
                    (read.tuning, read.zoned),
                    (tuning, zoned),
                    "seed {seed}, step {step}, voice {at}: {sent}"
                );
                if before.is_some_and(|read| (read.tuning, read.zoned) != (tuning, zoned)) {
                    moved += 1;
                }
            }
        }
        // The messages do move what the voices read.
        assert!(moved > 500, "seed {seed}: {moved}");
    }
}
