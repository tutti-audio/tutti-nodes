//! The General MIDI 2 (RP-024) readings an instrument applies itself: program and bank, the
//! role and program a patch is told, the effects, Controller Destination Setting and
//! Key-Based Instrument Control. Section numbers are of the GM2 specification, 1.2a.

use std::sync::Mutex;

use tutti_general_midi::slot_path;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::data_types::U28;
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::midi2::{Attribute, ChannelVoice, ControlValue, Velocity};
use tutti_ump::reserved::MaybeReserved;
use tutti_units::{Amplitude, Semitones};
use tutti_universal_sysex::controller_destination_setting::{
    self as destination, ControlSource, ControlledParameter, Destination,
};
use tutti_universal_sysex::device_control::global_parameter_control::{
    self as global, Parameter, ParameterIdWidth, ValueWidth,
};
use tutti_universal_sysex::key_based_instrument_control::{self as keyed, Control};
use tutti_universal_sysex::{Universal, device_control, universal};
use tutti_voice_allocation::{
    Bank, Patch, Program, Role, Strike, VoiceAllocator, VoiceConfig, VoiceSpec, chorus, reverb,
};

use crate::support::{ALL, apply_universal};

/// The Rhythm Channel of General MIDI 2: Channel 10.
const DRUMS: u8 = 9;

fn u7(value: u8) -> U7 {
    U7::new(value).unwrap()
}

fn channel(number: u8) -> MidiChannel {
    MidiChannel::new(number).unwrap()
}

fn key(number: u8) -> NoteNumber {
    NoteNumber::new(number).unwrap()
}

fn program_of(msb: u8, lsb: u8, number: u8) -> Program {
    Program {
        bank: Bank {
            msb: u7(msb),
            lsb: u7(lsb),
        },
        number: u7(number),
    }
}

fn core() -> VoiceAllocator {
    // General MIDI 2's Rhythm Channel.
    let mut drums = tutti_midi_set::Set::EMPTY;
    drums.insert(channel(DRUMS));
    VoiceAllocator::new(VoiceConfig::default().with_rhythm_channels(drums))
}

/// Keeps what it was told of the last note.
#[derive(Default)]
struct Told(Mutex<Option<Strike>>);

impl Patch for Told {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        *self.0.lock().unwrap() = Some(strike);
        spec(VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        });
    }
}

fn send(core: &mut VoiceAllocator, on: u8, message: ChannelVoice, patch: &Told) {
    core.receive(channel(on), message, patch, |_| Some(Amplitude::UNITY));
}

fn program_change(core: &mut VoiceAllocator, on: u8, msb: u8, lsb: u8, number: u8) {
    let message = ChannelVoice::ProgramChange {
        program: u7(number),
        bank: Some(Bank {
            msb: u7(msb),
            lsb: u7(lsb),
        }),
    };
    send(core, on, message, &Told::default());
}

/// The strike a patch is told of a Note On of `note` on `on`.
fn struck(core: &mut VoiceAllocator, on: u8, note: u8) -> Strike {
    let patch = Told::default();
    let message = ChannelVoice::NoteOn {
        note: key(note),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    };
    send(core, on, message, &patch);
    patch.0.into_inner().unwrap().expect("asked")
}

/// GM2 sections 3.2 and 3.3.1: every channel starts at program 0 of bank 79H/00H, Channel 10
/// of 78H/00H; a Program Change selects the program with the Bank Select before it, on its
/// channel alone.
#[test]
fn a_program_and_bank_are_kept_for_each_channel() {
    let mut core = core();
    assert_eq!(core.program(channel(0)), program_of(0x79, 0, 0));
    assert_eq!(core.program(channel(DRUMS)), program_of(0x78, 0, 0));
    program_change(&mut core, 0, 0x79, 2, 40);
    assert_eq!(core.program(channel(0)), program_of(0x79, 2, 40));
    assert_eq!(core.program(channel(1)), program_of(0x79, 0, 0));
}

/// GM2 sections 2.4 and 3.3.1: a patch is told the channel's program, bank and role, and Bank
/// 78H with a Program Change makes Channel 11 a Rhythm Channel.
#[test]
fn a_patch_is_told_the_program_bank_and_role_of_its_note() {
    let mut core = core();
    program_change(&mut core, 0, 0x79, 1, 24);
    let strike = struck(&mut core, 0, 60);
    assert_eq!(strike.channel, channel(0));
    assert_eq!(strike.key, key(60));
    assert_eq!(strike.velocity, Velocity::CENTER);
    assert_eq!(strike.program, program_of(0x79, 1, 24));
    assert_eq!(strike.role, Role::Melody);

    let strike = struck(&mut core, DRUMS, 36);
    assert_eq!(strike.role, Role::Rhythm);
    assert_eq!(strike.program, program_of(0x78, 0, 0));

    program_change(&mut core, 10, 0x78, 0, 8);
    let strike = struck(&mut core, 10, 38);
    assert_eq!(strike.role, Role::Rhythm);
    assert_eq!(strike.program, program_of(0x78, 0, 8));
}

fn global_parameter(core: &mut VoiceAllocator, path: global::SlotPath, pairs: &[(u32, u8)]) {
    let width = (
        ParameterIdWidth::new(1).unwrap(),
        ValueWidth::new(1).unwrap(),
    );
    let message = pairs.iter().fold(
        global::Message::new(path, width.0, width.1),
        |message, &(id, value)| {
            message
                .with_parameter(Parameter {
                    id: U28::new(id).unwrap(),
                    value: U28::new(value.into()).unwrap(),
                })
                .expect("fits")
        },
    );
    let message = device_control::Message::GlobalParameterControl(message);
    let message = Universal::RealTime(universal::RealTime::DeviceControl(message));
    apply_universal(core, ALL, message);
}

/// GM2 sections 4.4 and 4.5: the Reverb starts as a Large Hall and the Chorus as Chorus 3,
/// and Global Parameter Control sets their type and each parameter.
#[test]
fn the_reverb_and_chorus_are_what_global_parameter_control_set() {
    let mut core = core();
    assert_eq!(
        core.reverb(),
        reverb::Parameters::new(reverb::Type::LargeHall)
    );
    assert_eq!(
        core.chorus(),
        chorus::Parameters::new(chorus::Type::Chorus3)
    );
    // Parameter 0 is the type and 1 the Reverb Time.
    global_parameter(&mut core, slot_path::reverb(), &[(0, 8), (1, 70)]);
    assert_eq!(core.reverb().reverb_type, reverb::Type::Plate);
    assert_eq!(core.reverb().time, u7(70));
    // Parameter 0 is the type and 3 the Feedback.
    global_parameter(&mut core, slot_path::chorus(), &[(0, 5), (3, 90)]);
    assert_eq!(core.chorus().chorus_type, chorus::Type::Flanger);
    assert_eq!(core.chorus().feedback, u7(90));
}

/// GM2 section 4.6: Channel Pressure routed to Pitch and Amplitude. The pitch it adds is in
/// the channel's pitch; the ranges are the instrument's to apply.
#[test]
fn a_controller_destination_setting_is_read_back_for_its_channel() {
    let mut core = core();
    let pair = |parameter, range| Destination {
        parameter: MaybeReserved::Value(parameter),
        range: u7(range),
    };
    let message = destination::Message::new(ControlSource::ChannelPressure, channel(2))
        .with_destination(pair(ControlledParameter::Pitch, 0x40 + 12))
        .unwrap()
        .with_destination(pair(ControlledParameter::Amplitude, 0x20))
        .unwrap();
    let message = Universal::RealTime(universal::RealTime::ControllerDestinationSetting(message));
    apply_universal(&mut core, ALL, message);
    let routing = core.controller_destinations(channel(2));
    assert_eq!(
        routing.channel_pressure.pitch_offset(),
        Semitones::new(12.0)
    );
    assert_eq!(routing.channel_pressure.amplitude_ratio().get(), 0.5);
    assert_eq!(routing.control_change, None);
    assert_eq!(core.controller_destinations(channel(3)), Default::default());
    send(
        &mut core,
        2,
        ChannelVoice::ChannelPressure(ControlValue::MAX),
        &Told::default(),
    );
    assert_eq!(core.channel_pitch(channel(2)), Semitones::new(12.0));
}

/// GM2 sections 3.3.5 and 4.8: Key-Based Instrument Control sets a key of a Rhythm Channel,
/// whose Pan is otherwise its Drum Set's preset; a Melody Channel has neither.
#[test]
fn key_controls_and_key_pan_are_of_a_rhythm_channels_keys() {
    let mut core = core();
    let drums = channel(DRUMS);
    // The Standard Set's preset for the closed hi-hat, which is right of centre.
    let preset = core.key_pan(drums, key(42)).expect("a preset");
    assert_ne!(preset, u7(64));
    assert_eq!(core.key_pan(channel(0), key(42)), None);
    let message = keyed::Message::new(drums, key(42))
        .with_control(Control {
            controller: keyed::ControllerNumber::PAN,
            value: u7(3),
        })
        .unwrap()
        .with_control(Control {
            controller: keyed::ControllerNumber::NOTE_VOLUME,
            value: u7(32),
        })
        .unwrap();
    let message = Universal::RealTime(universal::RealTime::KeyBasedInstrumentControl(message));
    apply_universal(&mut core, ALL, message);
    assert_eq!(core.key_pan(drums, key(42)), Some(u7(3)));
    assert_eq!(core.key_controls(drums, key(42)).volume, u7(32));
    assert_eq!(core.key_controls(drums, key(43)).volume, u7(64));
}
