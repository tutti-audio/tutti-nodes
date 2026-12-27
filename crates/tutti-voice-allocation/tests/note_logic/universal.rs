//! The Universal System Exclusive messages the note logic reads: Master Volume
//! and Balance (M1 p.57), Master Fine and Coarse Tuning (CA-025) and General
//! MIDI System On, Level 2 System On and Off (M1 p.52, RP-003, RP-015, GM2
//! section 4).

use std::num::NonZeroUsize;

use crate::support::{
    ALL, OWN, apply_universal, balance, coarse_tuning, general_midi, note_on, receive, volume,
};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, U14};
use tutti_ump::midi2::{ChannelVoice, ControlValue};
use tutti_units::{Amplitude, Semitones};
use tutti_universal_sysex::tuning::{
    FrequencyData, KeyChange, KeyChanges, NonRealTime, RealTime, SingleNoteTuningChangeBank,
};
use tutti_universal_sysex::{Addressed, Recipient, Universal, general_information, gm, universal};
use tutti_voice_allocation::{
    ChannelSettings, DeviceId, Modes, Patch, Role, Strike, VoiceAllocator, VoiceCommand,
    VoiceConfig, VoiceSpec,
};

fn control_change(n: u8, value7: u32) -> ChannelVoice {
    ChannelVoice::ControlChange {
        controller: ControllerNumber::new(n).unwrap(),
        value: ControlValue::new(value7 << 25),
    }
}

/// The pitch of each channel a list of commands retunes.
fn retunes(commands: &[VoiceCommand]) -> Vec<(u8, f64)> {
    commands
        .iter()
        .filter_map(|c| match c {
            VoiceCommand::Retune { channel, bend } => Some((channel.get(), bend.get())),
            _ => None,
        })
        .collect()
}

/// The Master Volumes and Balances `core` keeps, each `[all-call, own]`.
fn levels(core: &VoiceAllocator) -> ([u16; 2], [u16; 2]) {
    let master = core.master();
    (
        master.volumes().map(U14::get),
        master.balances().map(U14::get),
    )
}

/// The levels before any message (M1 p.57): full volume, centred balance.
const DEFAULT_LEVELS: ([u16; 2], [u16; 2]) = ([0x3FFF; 2], [0x2000; 2]);

/// M1 p.57: Master Volume and Balance are kept as sent, the all-call level and
/// the device's own apart, for the instrument to apply; they tell no voice.
#[test]
fn master_volume_and_balance_are_kept_for_the_instrument() {
    let mut core = VoiceAllocator::new(VoiceConfig::poly(NonZeroUsize::new(4).unwrap()));
    assert_eq!(levels(&core), DEFAULT_LEVELS);
    assert!(apply_universal(&mut core, ALL, volume(0x2000)).is_empty());
    assert!(apply_universal(&mut core, OWN, balance(0x1000)).is_empty());
    assert_eq!(levels(&core), ([0x2000, 0x3FFF], [0x2000, 0x1000]));
}

/// [`VoiceAllocator::reset`] is a fresh start: the volume, balance and tuning
/// return to their defaults, the device's own levels with the all-call ones.
#[test]
fn reset_returns_the_own_and_all_call_master_levels_to_their_defaults() {
    let mut core = VoiceAllocator::new(VoiceConfig::poly(NonZeroUsize::new(4).unwrap()));
    for recipient in [OWN, ALL] {
        apply_universal(&mut core, recipient, volume(0x2000));
        apply_universal(&mut core, recipient, balance(0));
    }
    apply_universal(&mut core, ALL, coarse_tuning(0x4C));
    core.reset();
    assert_eq!(levels(&core), DEFAULT_LEVELS);
    let channel = MidiChannel::new(0).unwrap();
    assert_eq!(core.channel_pitch(channel), Semitones::new(0.0));
}

/// Two layers a strike.
struct Layered;
impl Patch for Layered {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        for tag in 0..2 {
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag,
            });
        }
    }
}

/// What the tuning receiver says of a note's key reaches each of its voices: the
/// `tune` of the command that moves it, the pitch a glide leaves, and a
/// [`VoiceCommand::Tune`] when a real-time message moves it where it sounds.
#[test]
fn every_voice_of_a_note_is_told_its_keys_tuning() {
    let mut core = VoiceAllocator::new(VoiceConfig::legato());
    apply_universal(
        &mut core,
        ALL,
        stored_note(0, 60, frequency_data(60, 0x1000)),
    );
    apply_universal(&mut core, ALL, stored_note(0, 64, frequency_data(63, 0)));
    let strike = |core: &mut VoiceAllocator, key| {
        core.receive(MidiChannel::MIN, note_on(key), &Layered, |_| {
            Some(Amplitude::UNITY)
        })
        .to_vec()
    };
    receive(&mut core, 0, control_change(65, 127));
    strike(&mut core, 60);
    let moved: Vec<(f64, f64)> = strike(&mut core, 64)
        .iter()
        .filter_map(|c| match c {
            VoiceCommand::Retarget { tune, glide, .. } => {
                Some((tune.get(), glide.expect("portamento").from_tune.get()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(moved, [(-1.0, 0.25); 2]);

    let mut changes = KeyChanges::new();
    let key = NoteNumber::new(64).unwrap();
    let frequency = frequency_data(66, 0);
    changes
        .push_within_capacity(KeyChange { key, frequency })
        .expect("room");
    let change = RealTime::NoteChange {
        program: U7::MIN,
        changes,
    };
    let out = apply_universal(
        &mut core,
        ALL,
        Universal::RealTime(universal::RealTime::MidiTuningStandard(change)),
    );
    let told: Vec<(u64, f64)> = out
        .iter()
        .filter_map(|c| match c {
            VoiceCommand::Tune { id, tune } => Some((id.get(), tune.get())),
            _ => None,
        })
        .collect();
    assert_eq!(told, [(1, 2.0), (2, 2.0)]);
}

/// Every channel's settings.
fn channels(core: &VoiceAllocator) -> Vec<ChannelSettings> {
    MidiChannel::all()
        .map(|channel| *core.channel(channel))
        .collect()
}

/// The Device Inquiry's messages are for whoever owns the wire: the note logic
/// takes nothing from them.
#[test]
fn the_identity_messages_change_nothing() {
    let mut core = VoiceAllocator::new(VoiceConfig::poly(NonZeroUsize::new(4).unwrap()));
    receive(&mut core, 0, note_on(60));
    let before = (channels(&core), levels(&core));
    let identity_request = Universal::NonRealTime(universal::NonRealTime::GeneralInformation(
        general_information::Message::IdentityRequest,
    ));
    assert!(apply_universal(&mut core, ALL, identity_request).is_empty());
    assert_eq!((channels(&core), levels(&core)), before);
}

/// The frequency data word of a pitch in semitones and steps of 1/16384.
fn frequency_data(semitone: u8, steps: u16) -> FrequencyData {
    FrequencyData::from_parts(U7::new(semitone).unwrap(), U14::new(steps).unwrap())
}

/// A non-real-time Single Note Tuning Change of `key` in `program` of bank 0.
fn stored_note(program: u8, key: u8, frequency: FrequencyData) -> Universal {
    let mut changes = KeyChanges::new();
    let key = NoteNumber::new(key).unwrap();
    changes
        .push_within_capacity(KeyChange { key, frequency })
        .expect("room");
    Universal::NonRealTime(universal::NonRealTime::MidiTuningStandard(
        NonRealTime::SingleNoteTuningChangeWithBank(SingleNoteTuningChangeBank {
            bank: U7::MIN,
            program: U7::new(program).unwrap(),
            changes,
        }),
    ))
}

/// What a General MIDI System message says to the voices: each is cut, sounding
/// or releasing, and every channel's pitch is told (GM2 section 4.9.1). Channel
/// 10 is then the Rhythm Channel.
#[test]
fn a_general_midi_reset_cuts_every_voice_and_retunes_every_channel() {
    let mut core = VoiceAllocator::new(VoiceConfig::poly(NonZeroUsize::new(4).unwrap()));
    receive(&mut core, 0, note_on(60));
    receive(&mut core, 5, note_on(62));
    let on = apply_universal(&mut core, ALL, general_midi(gm::Mode::Level2SystemOn));
    let cut: Vec<u64> = on
        .iter()
        .filter_map(|c| match c {
            VoiceCommand::Cut(id) => Some(id.get()),
            _ => None,
        })
        .collect();
    assert_eq!(cut, [1, 2]);
    let told: Vec<(u8, f64)> = (0..16).map(|channel| (channel, 0.0)).collect();
    assert_eq!(retunes(&on), told);
    // After the cuts, once: the tunings are cleared for the voices that ended before too.
    assert_eq!(on.last(), Some(&VoiceCommand::ResetPitches));
    assert_eq!(
        on.iter()
            .filter(|command| **command == VoiceCommand::ResetPitches)
            .count(),
        1
    );
    assert_eq!(core.role(MidiChannel::new(9).unwrap()), Role::Rhythm);
}

/// A Bulk Tuning Dump Request for the instrument's own ID is answered with the
/// dump, from that ID; one for another device is not.
#[test]
fn a_dump_request_for_this_device_is_answered() {
    let device = DeviceId::new(5).unwrap();
    let rules = VoiceConfig::poly(NonZeroUsize::new(4).unwrap()).with_device(device);
    let mut core = VoiceAllocator::new(rules);
    let request = NonRealTime::BulkTuningDumpRequest { program: U7::MIN };
    let message = Universal::NonRealTime(universal::NonRealTime::MidiTuningStandard(request));
    let ask = |core: &mut VoiceAllocator, device_id| {
        core.apply_universal(Addressed { device_id, message }).reply
    };
    let reply = ask(&mut core, Recipient::Device(device)).expect("answered");
    assert_eq!(reply.device_id, Recipient::Device(device));
    assert!(matches!(
        reply.message,
        Universal::NonRealTime(universal::NonRealTime::MidiTuningStandard(
            NonRealTime::BulkDumpReply { .. }
        ))
    ));
    assert_eq!(ask(&mut core, OWN), None);
}

/// What [`VoiceConfig::modes`] says of General MIDI is what the allocator does: a System On
/// returns a controller to the start unless the modes are the device's own alone.
#[test]
fn a_general_midi_system_on_does_what_the_modes_say() {
    let rules = VoiceConfig::default();
    let acts = !matches!(rules.modes(), Modes::Own(..));
    let mut core = VoiceAllocator::new(rules);
    let volume = ControllerNumber::CHANNEL_VOLUME;
    let start = core.channel(MidiChannel::MIN).controller(volume);
    let change = ChannelVoice::control_change(volume, ControlValue::MAX);
    receive(&mut core, 0, change);
    let system_on = general_midi(gm::Mode::Level2SystemOn);
    apply_universal(&mut core, ALL, system_on);
    assert_eq!(
        core.channel(MidiChannel::MIN).controller(volume) == start,
        acts
    );
}
