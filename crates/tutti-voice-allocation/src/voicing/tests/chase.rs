//! The chase.

use super::*;
use tutti_midi1::U14;
use tutti_ump::Message;
use tutti_universal_sysex::device_control;
use tutti_universal_sysex::tuning::FrequencyData;

/// The chase is addressed to the Group asked for, whatever Group the
/// receiver inside was built for.
#[test]
fn a_chase_is_addressed_to_the_group_asked_for() {
    let mut s = Sim::new(POLY);
    s.send(0, ChannelVoice::ChannelPressure(ControlValue::MAX), &One);
    let group = Group::new(3).unwrap();
    let mut groups = Vec::new();
    s.core.chase(group, |ump| match ump.decode() {
        Ok(Message::Midi2ChannelVoice(address, _)) => groups.push(address.group),
        other => panic!("MIDI 2.0 voice: {other:?}"),
    });
    assert_eq!(groups, [group]);
}

/// A fresh core fed the chase taken after a General MIDI 2 System On has
/// each channel's role and mode: the System On, which the chase writes
/// first and on the Group asked for, takes it out of rules that start in
/// Mono with a Rhythm Channel no Program Change can switch.
#[test]
fn a_chase_after_a_system_on_gives_a_fresh_core_the_roles_and_modes() {
    let rules = MONO.with_rhythm_channels([MidiChannel::new(2).unwrap()].into_iter().collect());
    let mut writer = Sim::new(rules);
    writer.core.apply_universal(Addressed {
        device_id: Recipient::AllCall,
        message: Universal::NonRealTime(universal::NonRealTime::GeneralMidi(
            gm::Mode::Level2SystemOn,
        )),
    });
    // A Mono Mode On, and Channel 11 made a Rhythm Channel.
    writer.control_change(0, 126, 1);
    writer.send(10, program_change(0, Some(PERCUSSION_BANK)), &One);

    let group = Group::new(3).unwrap();
    let mut packets = Vec::new();
    writer.core.chase(group, |ump| packets.push(ump));
    assert!(packets.len() <= VoiceAllocator::chase_messages(rules));
    assert!(packets.iter().all(|ump| ump.group() == Some(group)));

    let mut successor = Sim::new(rules);
    let mut reader = universal::Reader::new(group, DeviceId::DEFAULT);
    for ump in packets {
        if let Ok(Message::Midi2ChannelVoice(address, voice)) = ump.decode() {
            successor.send(address.channel.get(), voice, &One);
        } else if let Some(Received::Message(heard)) = reader.push(ump) {
            successor.core.apply_universal(heard);
        }
    }
    for channel in MidiChannel::all() {
        assert_eq!(
            (
                successor.core.role(channel),
                successor.core.channel_notes().mode(channel)
            ),
            (
                writer.core.role(channel),
                writer.core.channel_notes().mode(channel)
            ),
            "channel index {}",
            channel.get()
        );
    }
    // What the writer is in, so that the comparison is of something.
    let role = |index| writer.core.role(MidiChannel::new(index).unwrap());
    assert_eq!(
        [role(2), role(9), role(10)],
        [Role::Melody, Role::Rhythm, Role::Rhythm]
    );
    let mono = |index| {
        let channel = MidiChannel::new(index).unwrap();
        writer.core.channel_notes().is_mono(channel)
    };
    assert_eq!([mono(0), mono(1)], [true, false]);
}

/// A fresh core fed the chase has the device's master volume and the tuning
/// programs the writer's messages stored.
#[test]
fn a_chase_carries_the_master_volume_and_a_tuning_program() {
    let mut writer = Sim::new(POLY);
    writer.core.apply_universal(Addressed {
        device_id: Recipient::AllCall,
        message: Universal::RealTime(universal::RealTime::DeviceControl(
            device_control::Message::MasterVolume(U14::new(5000).unwrap()),
        )),
    });
    let (bank, program) = (U7::new(0).unwrap(), U7::new(0).unwrap());
    const SHARP: FrequencyData =
        FrequencyData::from_parts(U7::new(60).unwrap(), U14::new(0x2000).unwrap());
    let mut table = KeyTable::equal_temperament();
    table.set(NoteNumber::new(60).unwrap(), SHARP);
    writer.core.store_tuning(bank, program, table).unwrap();

    let group = Group::new(3).unwrap();
    let mut packets = Vec::new();
    writer.core.chase(group, |ump| packets.push(ump));

    let mut successor = Sim::new(POLY);
    let mut reader = universal::Reader::new(group, DeviceId::DEFAULT);
    for ump in packets {
        if let Ok(Message::Midi2ChannelVoice(address, voice)) = ump.decode() {
            successor.send(address.channel.get(), voice, &One);
        } else if let Some(Received::Message(heard)) = reader.push(ump) {
            successor.core.apply_universal(heard);
        }
    }
    assert_eq!(
        successor.core.master().volumes()[0],
        U14::new(5000).unwrap()
    );
    let got = successor.core.tuning(bank, program).unwrap();
    assert_eq!(got.get(NoteNumber::new(60).unwrap()), SHARP);
}
