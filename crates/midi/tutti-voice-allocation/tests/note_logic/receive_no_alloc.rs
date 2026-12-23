//! `VoiceAllocator::receive` allocates nothing, on every path: poly stealing, the
//! exclusive cut, mono and legato takeover, the return to a key that is down, the
//! pedals, the panics, the bends and the per-note controllers.

use std::num::{NonZeroU16, NonZeroUsize};

use assert_no_alloc::assert_no_alloc;
use tutti_midi_set::Set;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::parameter_number::Rpn;
use tutti_midi1::{MidiChannel, U7, U14};
use tutti_ump::midi2::{
    Attribute, BendValue, ChannelVoice, ControlValue, PerNoteManagement, Pitch,
    RegisteredPerNoteController, Velocity,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_units::Amplitude;
use tutti_universal_sysex::general_information::Message as Inquiry;
use tutti_universal_sysex::tuning::{
    FrequencyData, KeyChange, KeyChanges, KeyTable, Name, NonRealTime, Offsets, RealTime,
    ScaleOctave, SingleNoteTuningChangeBank,
};
use tutti_universal_sysex::{Addressed, Universal, device_control, gm, universal};
use tutti_voice_allocation::{
    Capacity, Count, Mode, Order, Patch, Steal, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceId,
    VoiceSpec,
};

use super::support::{ALL, OWN};

/// Two layers, one exclusive class.
struct Grouped;
impl Patch for Grouped {
    fn voices(&self, _: MidiChannel, _: NoteNumber, _: Velocity, spec: &mut dyn FnMut(VoiceSpec)) {
        for tag in 0..2 {
            spec(VoiceSpec {
                group: NonZeroU16::new(7),
                scope: 1,
                tag,
            });
        }
    }
}

fn rules(mode: Mode) -> VoiceConfig {
    VoiceConfig::poly(NonZeroUsize::new(6).unwrap())
        .with_mode(mode)
        .with_steal(Steal::By(Order::Quietest))
        .with_exclusive_groups(true)
}

#[test]
fn receive_is_allocation_free_in_every_mode() {
    for mode in [Mode::Poly, Mode::Mono, Mode::Legato] {
        let mut core = VoiceAllocator::new(rules(mode));
        let mut voices: Vec<(VoiceId, Amplitude)> = Vec::with_capacity(4096);
        let channel = |n| MidiChannel::new(n).unwrap();
        let control_change = |n: u8, v: u32| ChannelVoice::ControlChange {
            controller: ControllerNumber::new(n).unwrap(),
            value: ControlValue::new(v << 25),
        };
        assert_no_alloc(|| {
            for round in 0..300u32 {
                let k = 40 + (round * 7 % 30) as u8;
                let c = channel((round % 3) as u8);
                let messages = [
                    ChannelVoice::NoteOn {
                        note: NoteNumber::new(k).unwrap(),
                        velocity: Velocity::CENTER,
                        attribute: Attribute::NoAttributeData,
                    },
                    ChannelVoice::NoteOn {
                        note: NoteNumber::new(k + 3).unwrap(),
                        velocity: Velocity::new(0x4000),
                        attribute: Attribute::NoAttributeData,
                    },
                    ChannelVoice::NoteOff {
                        note: NoteNumber::new(k + 3).unwrap(),
                        velocity: Velocity::CENTER,
                        attribute: Attribute::NoAttributeData,
                    },
                    // Per-note state: stored before and during a note, set
                    // by every message kind, detached, reset, and a
                    // sensitivity that moves the stored bends.
                    ChannelVoice::RegisteredPerNoteController {
                        note: NoteNumber::new(k).unwrap(),
                        controller: MaybeReserved::Value(RegisteredPerNoteController::Pitch7_25),
                        value: ControlValue::new(60 << 25),
                    },
                    ChannelVoice::PerNotePitchBend {
                        note: NoteNumber::new(k).unwrap(),
                        value: BendValue::new(round.wrapping_mul(0x0101_0101)),
                    },
                    ChannelVoice::PolyPressure {
                        note: NoteNumber::new(k).unwrap(),
                        value: ControlValue::new(1 << 30),
                    },
                    ChannelVoice::AssignablePerNoteController {
                        note: NoteNumber::new(k).unwrap(),
                        controller: 74,
                        value: ControlValue::new(1 << 30),
                    },
                    ChannelVoice::RegisteredController {
                        controller: Rpn::SENSITIVITY_OF_PER_NOTE_PITCH_BEND,
                        value: ControlValue::new((round % 48) << 25),
                    },
                    ChannelVoice::PerNoteManagement {
                        note: NoteNumber::new(k).unwrap(),
                        management: [
                            PerNoteManagement::Detach,
                            PerNoteManagement::Reset,
                            PerNoteManagement::DetachAndReset,
                        ][(round % 3) as usize],
                    },
                    ChannelVoice::NoteOn {
                        note: NoteNumber::new(k).unwrap(),
                        velocity: Velocity::CENTER,
                        attribute: Attribute::Pitch7_9(Pitch::from_q7_9(60 << 9)),
                    },
                    control_change(64, round % 2 * 127),
                    control_change(66, round % 3 / 2 * 127),
                    // The channel's controllers, its portamento and legato
                    // switches, a Portamento Control, the channel's registered
                    // parameters and pressure.
                    control_change(1, round % 128),
                    control_change(33, round % 128),
                    control_change(5, round % 128),
                    control_change(7, round % 128),
                    control_change(10, round % 128),
                    control_change(11, round % 128),
                    control_change(65, round % 2 * 127),
                    control_change(68, round % 3 / 2 * 127),
                    control_change(84, k.into()),
                    ChannelVoice::ChannelPressure(ControlValue::new(
                        round.wrapping_mul(0x0101_0101),
                    )),
                    ChannelVoice::RegisteredController {
                        controller: Rpn::new(
                            U7::MIN,
                            U7::new([1, 2, 5][(round % 3) as usize]).unwrap(),
                        ),
                        value: ControlValue::new((round % 128) << 25),
                    },
                    ChannelVoice::PitchBend(BendValue::new(round.wrapping_mul(0x0101_0101))),
                    ChannelVoice::NoteOff {
                        note: NoteNumber::new(k).unwrap(),
                        velocity: Velocity::CENTER,
                        attribute: Attribute::NoAttributeData,
                    },
                    control_change([120, 121, 123, 124][(round % 4) as usize], 0),
                ];
                if round % 97 == 96 {
                    // `reset` clears the per-note state in place.
                    core.reset();
                }
                for &m in &messages {
                    // The instrument's side, without allocating: the views
                    // are rebuilt from what the commands left.
                    for command in core.receive(c, m, &Grouped, |id| {
                        voices.iter().find(|v| v.0 == id).map(|v| v.1)
                    }) {
                        match *command {
                            VoiceCommand::Start { id, steal, .. } => {
                                voices.retain(|v| Some(v.0) != steal);
                                voices.push((id, Amplitude::clamped(0.5)));
                            }
                            VoiceCommand::Cut(id) => voices.retain(|v| v.0 != id),
                            _ => {}
                        }
                    }
                }
            }
        });
    }
}

/// The Universal messages: master volume, balance and tuning, and a General
/// MIDI reset that cuts every voice, allocate nothing.
#[test]
fn universal_is_allocation_free() {
    let mut core = VoiceAllocator::new(
        VoiceConfig::poly(NonZeroUsize::new(6).unwrap())
            .with_rhythm_channels([MidiChannel::new(9).unwrap()].into_iter().collect()),
    );
    let note_on = |k: u8| ChannelVoice::NoteOn {
        note: NoteNumber::new(k).unwrap(),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    };
    assert_no_alloc(|| {
        for round in 0..200u16 {
            for k in 40..46 {
                let level = |_: VoiceId| Some(Amplitude::UNITY);
                std::hint::black_box(core.receive(
                    MidiChannel::new(0).unwrap(),
                    note_on(k),
                    &Grouped,
                    level,
                ));
            }
            let device_control_message =
                |m| Universal::RealTime(universal::RealTime::DeviceControl(m));
            for message in [
                device_control_message(device_control::Message::MasterVolume(U14::masked(round))),
                device_control_message(device_control::Message::MasterBalance(U14::masked(
                    round * 3,
                ))),
                device_control_message(device_control::Message::MasterFineTuning(U14::masked(
                    round * 7,
                ))),
                device_control_message(device_control::Message::MasterCoarseTuning(
                    U7::new((round % 128) as u8).unwrap(),
                )),
                Universal::NonRealTime(universal::NonRealTime::GeneralInformation(
                    Inquiry::IdentityRequest,
                )),
                Universal::NonRealTime(universal::NonRealTime::GeneralMidi(if round % 2 == 0 {
                    gm::Mode::SystemOn
                } else {
                    gm::Mode::SystemOff
                })),
            ] {
                let device_id = if round % 3 == 0 { OWN } else { ALL };
                std::hint::black_box(core.apply_universal(Addressed { device_id, message }));
            }
            std::hint::black_box(core.master().volumes());
        }
    });
}

/// The MIDI Tuning Standard on the audio path: every message (real time and
/// not, for programs the core holds and ones it refuses, dumps, both Scale/Octave
/// forms), the Tuning Program and Bank Select that retunes sounding notes, and
/// the notes that start and move under them allocate nothing, in every mode.
#[test]
fn mts_is_allocation_free() {
    for mode in [Mode::Poly, Mode::Mono, Mode::Legato] {
        let mut core = VoiceAllocator::new(
            VoiceConfig::poly(NonZeroUsize::new(6).unwrap())
                .with_mode(mode)
                .with_rhythm_channels([MidiChannel::new(9).unwrap()].into_iter().collect())
                .with_tuning_capacity(Capacity::new(
                    Count::new(2).unwrap(),
                    Count::new(8).unwrap(),
                )),
        );
        let note_on = |k: u8| ChannelVoice::NoteOn {
            note: NoteNumber::new(k).unwrap(),
            velocity: Velocity::CENTER,
            attribute: Attribute::NoAttributeData,
        };
        let select = |rpn: Rpn, v: u8| ChannelVoice::RegisteredController {
            controller: rpn,
            value: ControlValue::new(u32::from(v) << 25),
        };
        let name = Name::new([U7::new(b'm').unwrap(); 16]);
        let mut table = KeyTable::equal_temperament();
        table.set(NoteNumber::new(44).unwrap(), frequency_data(50 << 14 | 77));
        assert_no_alloc(|| {
            for round in 0..200u32 {
                let r = round as u8;
                let mut changes = KeyChanges::new();
                for k in 0..(round % 20) as u8 {
                    let change = KeyChange {
                        key: NoteNumber::new(40 + k).unwrap(),
                        frequency: frequency_data(((40 + u32::from(k)) << 14) | round),
                    };
                    changes.push_within_capacity(change).expect("room");
                }
                let channels = Set::<MidiChannel>::masked(round as u16);
                let bytes = Offsets([U7::new(r % 128).unwrap(); 12]);
                let words = Offsets([U14::masked(round as u16 * 97); 12]);
                let real = round % 3 != 0;
                let channel = MidiChannel::new((round % 3) as u8).unwrap();
                for k in 40..46 {
                    let level = |_: VoiceId| Some(Amplitude::UNITY);
                    std::hint::black_box(core.receive(channel, note_on(k), &Grouped, level));
                }
                for (rpn, v) in [
                    (Rpn::TUNING_PROGRAM_SELECT, r % 10),
                    (Rpn::TUNING_BANK_SELECT, r % 3),
                ] {
                    let level = |_: VoiceId| Some(Amplitude::UNITY);
                    std::hint::black_box(core.receive(channel, select(rpn, v), &Grouped, level));
                }
                let bank = U7::new(r % 3).unwrap();
                let program = U7::new(r % 10).unwrap();
                let with_bank = SingleNoteTuningChangeBank {
                    bank,
                    program,
                    changes,
                };
                let now = |m| Universal::RealTime(universal::RealTime::MidiTuningStandard(m));
                let setup =
                    |m| Universal::NonRealTime(universal::NonRealTime::MidiTuningStandard(m));
                let octave = if round % 2 == 0 {
                    let tuning = ScaleOctave {
                        channels,
                        offsets: bytes,
                    };
                    if real {
                        now(RealTime::ScaleOctaveTuning1Byte(tuning))
                    } else {
                        setup(NonRealTime::ScaleOctaveTuning1Byte(tuning))
                    }
                } else {
                    let tuning = ScaleOctave {
                        channels,
                        offsets: words,
                    };
                    if real {
                        now(RealTime::ScaleOctaveTuning2Byte(tuning))
                    } else {
                        setup(NonRealTime::ScaleOctaveTuning2Byte(tuning))
                    }
                };
                let note_change = if round % 4 == 0 {
                    now(RealTime::NoteChange { program, changes })
                } else {
                    now(RealTime::SingleNoteTuningChangeWithBank(with_bank))
                };
                for message in [
                    setup(NonRealTime::SingleNoteTuningChangeWithBank(with_bank)),
                    note_change,
                    octave,
                    setup(NonRealTime::KeyBasedTuningDump {
                        bank,
                        program: U7::new(r % 9).unwrap(),
                        name,
                        table,
                    }),
                    setup(NonRealTime::BulkDumpReply {
                        program,
                        name,
                        table,
                    }),
                    setup(NonRealTime::ScaleOctaveTuningDump1Byte {
                        bank,
                        program: U7::new(r % 9).unwrap(),
                        name,
                        offsets: bytes,
                    }),
                    setup(NonRealTime::ScaleOctaveTuningDump2Byte {
                        bank,
                        program: U7::new(r % 9).unwrap(),
                        name,
                        offsets: words,
                    }),
                    setup(NonRealTime::BulkTuningDumpRequest {
                        program: U7::new(r % 128).unwrap(),
                    }),
                ] {
                    std::hint::black_box(core.apply_universal(Addressed {
                        device_id: ALL,
                        message,
                    }));
                }
            }
        });
        assert!(core.losses().refused > 0, "the refusals were exercised");
    }
}

/// The frequency data word `raw`: a semitone in the top 7 bits and a 14-bit
/// fraction.
fn frequency_data(raw: u32) -> FrequencyData {
    FrequencyData::from_parts(
        U7::masked((raw >> 14) as u8),
        U14::masked((raw & 0x3FFF) as u16),
    )
}
