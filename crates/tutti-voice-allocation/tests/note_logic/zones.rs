//! MPE zones on input and Active Sensing, as the voices hear them.

use std::num::{NonZeroU16, NonZeroUsize};

use assert_no_alloc::assert_no_alloc;
use tutti_midi_ci_profiles::mpe::{ChannelResponse, Zone, ZoneSet};
use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::parameter_number::Rpn;
use tutti_mpe::profile;
use tutti_mpe::zone::{Configuration, Kind, MemberCount};
use tutti_ump::Group;
use tutti_ump::midi2::{
    Attribute, BendValue, ChannelVoice, ControlValue, RegisteredPerNoteController, Velocity,
};
use tutti_units::{Amplitude, Semitones};
use tutti_universal_sysex::universal::{Reader, Received};
use tutti_voice_allocation::{
    NoteControl, Patch, Strike, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceId, VoiceSpec,
    Zones,
};

use super::support::{ALL, One, apply_universal, coarse_tuning, note_on, receive};

fn rules() -> VoiceConfig {
    VoiceConfig::poly(NonZeroUsize::new(16).unwrap())
}

fn channel(number: u8) -> MidiChannel {
    MidiChannel::new(number).unwrap()
}

fn note_number(number: u8) -> NoteNumber {
    NoteNumber::new(number).unwrap()
}

fn note_off(number: u8) -> ChannelVoice {
    ChannelVoice::NoteOff {
        note: note_number(number),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    }
}

fn control_change(controller: u8, value: u8) -> ChannelVoice {
    ChannelVoice::ControlChange {
        controller: ControllerNumber::new(controller).unwrap(),
        value: ControlValue::new(u32::from(value) << 25),
    }
}

/// The MPE Configuration Message for a zone of `members` Member Channels.
fn configuration(members: u8) -> ChannelVoice {
    ChannelVoice::RegisteredController {
        controller: Rpn::MPE_CONFIGURATION_MESSAGE,
        value: ControlValue::new(u32::from(members) << 25),
    }
}

fn zones(members: u8) -> Zones {
    let count = MemberCount::new(members).unwrap();
    Zones::from_zone(Configuration::new(Kind::Lower, count).into())
}

/// One voice in one exclusive group.
struct Exclusive;
impl Patch for Exclusive {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec {
            group: NonZeroU16::new(1),
            scope: 0,
            tag: 0,
        });
    }
}

/// The MPE Profile enabled on channels 1 to 8 as the specification numbers them,
/// polyphonic.
fn profile_zone() -> ZoneSet<Zone> {
    let span = profile::Zone::new(channel(0), MemberCount::new(7).unwrap()).unwrap();
    let zone = Zone::new(span, Zone::DEFAULT_RANGE).with_response(ChannelResponse::Polyphonic);
    ZoneSet::single(zone)
}

/// A core with the Lower Zone of Member Channels 1 to `members`, configured as a
/// message on the wire does.
fn lower_zone(members: u8) -> VoiceAllocator {
    let mut core = VoiceAllocator::new(rules());
    receive(&mut core, 0, configuration(members));
    core
}

/// Strikes `number` on channel `on` and returns the voice it starts.
fn strike(core: &mut VoiceAllocator, on: u8, number: u8) -> VoiceId {
    started(&receive(core, on, note_on(number)))
}

fn started(commands: &[VoiceCommand]) -> VoiceId {
    commands
        .iter()
        .find_map(|command| match *command {
            VoiceCommand::Start { id, .. } => Some(id),
            _ => None,
        })
        .expect("a voice started")
}

fn released(commands: &[VoiceCommand]) -> Vec<VoiceId> {
    commands
        .iter()
        .filter_map(|command| match *command {
            VoiceCommand::Release { id, .. } => Some(id),
            _ => None,
        })
        .collect()
}

fn cut_ids(commands: &[VoiceCommand]) -> Vec<VoiceId> {
    commands
        .iter()
        .filter_map(|command| match *command {
            VoiceCommand::Cut(id) => Some(id),
            _ => None,
        })
        .collect()
}

fn retuned(commands: &[VoiceCommand]) -> Vec<(u8, Semitones)> {
    commands
        .iter()
        .filter_map(|command| match *command {
            VoiceCommand::Retune { channel, bend } => Some((channel.get(), bend)),
            _ => None,
        })
        .collect()
}

/// A zone note's third dimension (Control Change 74).
fn third(id: VoiceId, value: u32) -> VoiceCommand {
    VoiceCommand::Control {
        id,
        control: NoteControl::Registered(
            RegisteredPerNoteController::SoundController5,
            ControlValue::new(value),
        ),
    }
}

/// A note's pitch of its own: its key's, and the bend of its zone on it.
fn pitch(id: VoiceId, key: f64, bend: f64) -> VoiceCommand {
    VoiceCommand::Control {
        id,
        control: NoteControl::Pitch {
            key: Semitones::new(key),
            per_note_bend: Semitones::new(bend),
        },
    }
}

/// A zone note's pitch is its key with its Member Channel's bend (48 semitones at
/// full) and the Manager Channel's (2) on it, told whole, and the channel adds
/// nothing. Another note follows the Manager's bend alone.
#[test]
fn a_zone_note_follows_its_member_bend_and_the_manager_bend() {
    let mut core = lower_zone(7);
    let first = strike(&mut core, 1, 60);
    let second = strike(&mut core, 2, 64);
    let member = receive(&mut core, 1, ChannelVoice::PitchBend(BendValue::MAX));
    assert_eq!(member, [pitch(first, 60.0, 48.0)]);
    let manager = receive(&mut core, 0, ChannelVoice::PitchBend(BendValue::MAX));
    assert_eq!(
        manager,
        [pitch(first, 60.0, 50.0), pitch(second, 64.0, 2.0)]
    );
    assert_eq!(core.channel_pitch(channel(1)), Semitones::new(0.0));
    assert_eq!(core.channel_pitch(channel(0)), Semitones::new(0.0));
}

/// A tuning of the whole instrument moves every channel's pitch, a zone's Member
/// Channels' too, and their notes are told nothing of their own. The Member
/// Channels are in no Mono mode, whatever the instrument's own is.
#[test]
fn a_tuning_message_tells_a_zone_note_its_pitch() {
    let mut core = VoiceAllocator::new(VoiceConfig::mono());
    receive(&mut core, 0, configuration(7));
    strike(&mut core, 1, 60);
    strike(&mut core, 1, 64);
    let commands = apply_universal(&mut core, ALL, coarse_tuning(76));
    let moved: Vec<(u8, Semitones)> = (0..16).map(|on| (on, Semitones::new(12.0))).collect();
    assert_eq!(retuned(&commands), moved);
    assert_eq!(commands.len(), 16);
}

/// The pitch of its own the first command, a start, says the note has.
fn start_pitch(commands: &[VoiceCommand]) -> Option<Semitones> {
    match commands.first() {
        Some(&VoiceCommand::Start { own_pitch, .. }) => own_pitch,
        other => panic!("no start: {other:?}"),
    }
}

/// The start of a note struck after its Member Channel's bend says its pitch.
#[test]
fn a_zone_note_is_told_the_bend_it_starts_with() {
    let mut core = lower_zone(7);
    receive(&mut core, 1, ChannelVoice::PitchBend(BendValue::MAX));
    let commands = receive(&mut core, 1, note_on(60));
    let id = started(&commands);
    assert_eq!(start_pitch(&commands), Some(Semitones::new(108.0)));
    assert_eq!(commands[1..], [third(id, 0x8000_0000)]);
}

/// The Manager Channel's damper keeps the notes of every Member Channel after
/// their Note Offs, and lifting it releases them.
#[test]
fn a_managers_damper_keeps_the_zones_notes_down() {
    let mut core = lower_zone(7);
    let first = strike(&mut core, 1, 60);
    let second = strike(&mut core, 2, 62);
    receive(&mut core, 0, control_change(64, 127));
    assert_eq!(released(&receive(&mut core, 1, note_off(60))), []);
    assert_eq!(released(&receive(&mut core, 2, note_off(62))), []);
    assert_eq!(
        released(&receive(&mut core, 0, control_change(64, 0))),
        [first, second]
    );
}

/// A Member Channel's pressure and CC 74 reach the voices of its note alone.
#[test]
fn a_members_pressure_and_third_dimension_reach_its_note_alone() {
    let mut core = lower_zone(7);
    let first = strike(&mut core, 1, 60);
    strike(&mut core, 2, 62);
    let value = ControlValue::new(1 << 30);
    assert_eq!(
        receive(&mut core, 1, ChannelVoice::ChannelPressure(value)),
        [VoiceCommand::Control {
            id: first,
            control: NoteControl::Pressure(value),
        }]
    );
    assert_eq!(
        receive(
            &mut core,
            1,
            ChannelVoice::ControlChange {
                controller: ControllerNumber::SOUND_CONTROLLER_5,
                value,
            }
        ),
        [VoiceCommand::Control {
            id: first,
            control: NoteControl::Registered(RegisteredPerNoteController::SoundController5, value),
        }]
    );
}

/// An MPE Configuration Message cuts the voices of each channel that enters or
/// leaves the zone, the releasing ones too, and tells that channel's pitch. A
/// channel it leaves alone keeps its voice.
#[test]
fn a_configuration_message_stops_the_notes_of_the_channels_it_changes() {
    let mut core = VoiceAllocator::new(rules());
    receive(&mut core, 2, ChannelVoice::PitchBend(BendValue::MAX));
    let releasing = strike(&mut core, 1, 59);
    receive(&mut core, 1, note_off(59));
    let entering = strike(&mut core, 2, 60);
    let outside = strike(&mut core, 8, 62);
    let commands = receive(&mut core, 0, configuration(3));
    assert_eq!(cut_ids(&commands), [releasing, entering]);
    // Channel 2 alone had a bend to lose.
    assert_eq!(retuned(&commands), [(2, Semitones::new(0.0))]);

    // Shrinking the zone moves channels 2 and 3 out of it alone.
    let kept = strike(&mut core, 1, 64);
    let leaving = strike(&mut core, 3, 65);
    let commands = receive(&mut core, 0, configuration(1));
    assert_eq!(cut_ids(&commands), [leaving]);
    assert!(!cut_ids(&commands).contains(&kept) && !cut_ids(&commands).contains(&outside));
    assert_eq!(retuned(&commands), [], "no channel's pitch moved");
}

/// Zones the instrument sets cut the voices of the channels that enter or leave
/// them and tell each channel's pitch that moved: a Member Channel keeps its
/// tuning and loses its bend.
#[test]
fn zones_the_instrument_sets_act_as_a_configuration_message() {
    let mut core = VoiceAllocator::new(rules());
    apply_universal(&mut core, ALL, coarse_tuning(76));
    receive(&mut core, 1, ChannelVoice::PitchBend(BendValue::MAX));
    let before = strike(&mut core, 1, 60);
    let commands = core.set_layout(Some(zones(3))).to_vec();
    assert_eq!(cut_ids(&commands), [before]);
    assert_eq!(retuned(&commands), [(1, Semitones::new(12.0))]);
    assert_eq!(core.channel_pitch(channel(1)), Semitones::new(12.0));
    let inside = strike(&mut core, 1, 60);
    let commands = core.set_layout(None).to_vec();
    assert_eq!(cut_ids(&commands), [inside]);
    assert_eq!(core.channel_pitch(channel(1)), Semitones::new(12.0));
}

/// All Sound Off on a Member Channel cuts that channel's voices, the releasing
/// ones too. MPE 1.1 has a receiver ignore it on the Manager Channel (M1-100
/// Appendix E).
#[test]
fn all_sound_off_in_an_mpe_zone_is_a_member_channels_alone() {
    let mut core = lower_zone(7);
    let first = strike(&mut core, 1, 60);
    strike(&mut core, 2, 62);
    strike(&mut core, 0, 64);
    receive(&mut core, 1, note_off(60));
    assert_eq!(
        cut_ids(&receive(&mut core, 1, control_change(120, 0))),
        [first]
    );
    assert_eq!(receive(&mut core, 0, control_change(120, 0)), []);
}

/// Where the zone takes All Sound Off on the Manager Channel, as the MPE Profile
/// does, it cuts every voice of the zone, a releasing one too, and no other.
#[test]
fn all_sound_off_on_a_profile_manager_cuts_the_zone() {
    let mut core = VoiceAllocator::with_layout(rules(), Some(profile_zone()));
    let mut send = |on, voice| {
        core.receive(channel(on), voice, &One, |_| Some(Amplitude::UNITY))
            .to_vec()
    };
    let first = started(&send(1, note_on(60)));
    let releasing = started(&send(2, note_on(62)));
    let outside = started(&send(8, note_on(65)));
    send(2, note_off(62));
    let gone = cut_ids(&send(0, control_change(120, 0)));
    assert_eq!(gone, [first, releasing]);
    assert!(!gone.contains(&outside));
}

/// A voice an exclusive group damped, which the receiver only follows as fading,
/// is cut by All Sound Off as any other: on a channel in no zone, on a Member
/// Channel, and on a Manager Channel that takes it.
#[test]
fn all_sound_off_cuts_a_damped_voice_too() {
    for (layout, struck_on, sent_on) in [
        (None, 0, 0),
        (Some(profile_zone()), 1, 1),
        (Some(profile_zone()), 1, 0),
    ] {
        let rules = rules().with_exclusive_groups(true);
        let mut core = VoiceAllocator::with_layout(rules, layout);
        let mut send = |on, voice| {
            core.receive(channel(on), voice, &Exclusive, |_| Some(Amplitude::UNITY))
                .to_vec()
        };
        let damped = started(&send(struck_on, note_on(60)));
        let second = send(struck_on, note_on(62));
        assert!(second.contains(&VoiceCommand::Damp(damped)));
        // Which of the two cuts comes first is no rule: they are separate voices.
        let mut cuts = cut_ids(&send(sent_on, control_change(120, 0)));
        cuts.sort_unstable();
        assert_eq!(cuts, [damped, started(&second)]);
    }
}

/// A Program Change on a Manager Channel is every channel's of its zone, one on
/// a Member Channel is ignored, and one outside the zone is its channel's.
#[test]
fn a_program_change_reaches_its_zone() {
    let mut core = lower_zone(3);
    assert_eq!(core.layout().map(|z| z.zones().count()), Some(1));
    let program = |number| ChannelVoice::ProgramChange {
        program: tutti_midi1::U7::new(number).unwrap(),
        bank: None,
    };
    let number = |core: &VoiceAllocator, at| core.program(channel(at)).number.get();
    receive(&mut core, 0, program(48));
    assert_eq!([0, 1, 3, 8].map(|at| number(&core, at)), [48, 48, 48, 0]);
    receive(&mut core, 1, program(5));
    assert_eq!(number(&core, 1), 48);
    receive(&mut core, 8, program(9));
    assert_eq!([number(&core, 8), number(&core, 0)], [9, 48]);
}

/// Under the MIDI-CI MPE Profile's rules a Member Channel's damper is ignored and
/// the Manager's keeps the note.
#[test]
fn the_profiles_zones_are_taken_as_a_layout() {
    let mut core = VoiceAllocator::with_layout(rules(), Some(profile_zone()));
    let mut send = |on, voice| {
        core.receive(channel(on), voice, &One, |_| Some(Amplitude::UNITY))
            .to_vec()
    };
    let id = started(&send(1, note_on(60)));
    send(1, control_change(64, 127));
    assert_eq!(released(&send(1, note_off(60))), [id]);
    send(0, control_change(64, 127));
    let id = started(&send(2, note_on(62)));
    assert_eq!(released(&send(2, note_off(62))), []);
    assert_eq!(released(&send(0, control_change(64, 0))), [id]);
}

/// Turning the voices off, as a timed out input does, releases every voice, those a pedal
/// keeps too.
#[test]
fn turning_the_voices_off_releases_every_voice() {
    let mut core = VoiceAllocator::new(rules());
    let damped = strike(&mut core, 0, 60);
    let down = strike(&mut core, 9, 36);
    receive(&mut core, 0, control_change(64, 127));
    receive(&mut core, 0, note_off(60));
    assert_eq!(released(core.turn_voices_off()), [damped, down]);
    let again = strike(&mut core, 1, 64);
    assert_eq!(released(core.turn_voices_off()), [again]);
}

/// The zones a core is built with are what `reset` returns it to, whatever a
/// message or `set_layout` changed since (M1-100 section 2.2.2: a device may be
/// in MPE mode at power-up), and a chase turns off such a zone the core no
/// longer has.
#[test]
fn reset_returns_to_the_zones_the_core_was_built_with() {
    let mut core = VoiceAllocator::with_layout(rules(), Some(zones(3)));
    receive(&mut core, 0, configuration(7));
    assert_eq!(core.layout(), Some(zones(7)));
    core.reset();
    assert_eq!(core.layout(), Some(zones(3)));
    core.set_layout(None);
    let mut successor = VoiceAllocator::with_layout(rules(), Some(zones(3)));
    core.chase(Group::MIN, |ump| {
        if let Ok(tutti_ump::Message::Midi2ChannelVoice(address, voice)) = ump.decode() {
            receive(&mut successor, address.channel.get(), voice);
        }
    });
    assert_eq!(successor.layout().map(|z| z.zones().count()), None);
    core.reset();
    assert_eq!(core.layout(), Some(zones(3)));

    let mut core = VoiceAllocator::new(rules());
    receive(&mut core, 0, configuration(7));
    core.reset();
    assert_eq!(core.layout(), None);
}

/// A successor fed the chase has the zones and what their channels were told, so
/// a note it is struck sounds as here.
#[test]
fn a_chase_carries_the_zones() {
    let mut core = lower_zone(7);
    receive(&mut core, 1, ChannelVoice::PitchBend(BendValue::MAX));
    let mut packets = Vec::new();
    core.chase(Group::MIN, |ump| packets.push(ump));
    assert!(packets.len() <= VoiceAllocator::chase_messages(rules()));

    let mut successor = VoiceAllocator::new(rules());
    let mut reader = Reader::new(Group::MIN, tutti_voice_allocation::DeviceId::DEFAULT);
    for ump in packets {
        match ump.decode() {
            Ok(tutti_ump::Message::Midi2ChannelVoice(address, voice)) => {
                receive(&mut successor, address.channel.get(), voice);
            }
            Ok(tutti_ump::Message::SysEx7(..)) => {
                if let Some(Received::Message(heard)) = reader.push(ump) {
                    successor.apply_universal(heard);
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let commands = receive(&mut successor, 1, note_on(60));
    let id = started(&commands);
    assert_eq!(start_pitch(&commands), Some(Semitones::new(108.0)));
    assert_eq!(commands[1..], [third(id, 0x8000_0000)]);
}

/// Zones, their messages and the timeout allocate nothing, with every voice
/// sounding, and in a copy too.
#[test]
fn zones_and_turning_voices_off_allocate_nothing() {
    let original = VoiceAllocator::new(rules());
    let mut core = original.clone();
    assert_no_alloc(|| {
        for round in 0..20u8 {
            let level = |_: VoiceId| Some(Amplitude::UNITY);
            let send = |core: &mut VoiceAllocator, on: u8, voice| {
                std::hint::black_box(core.receive(channel(on), voice, &One, level).len());
            };
            send(&mut core, 0, configuration(7 + round % 2));
            send(&mut core, 0, control_change(64, 127));
            for on in 1..=15 {
                send(&mut core, on, note_on(40 + on + round % 3));
            }
            for on in [1, 0] {
                send(&mut core, on, ChannelVoice::PitchBend(BendValue::MAX));
                send(
                    &mut core,
                    on,
                    ChannelVoice::ChannelPressure(ControlValue::new(1 << 30)),
                );
                send(&mut core, on, control_change(74, 100));
            }
            send(&mut core, 0, control_change(121, 0));
            send(&mut core, 0, configuration(0));
            send(&mut core, 0, configuration(15));
            for on in 1..=15 {
                send(&mut core, on, note_on(60 + on));
            }
            send(&mut core, 0, control_change(123, 0));
            std::hint::black_box(core.turn_voices_off().len());
            std::hint::black_box(core.set_layout(Some(zones(5))).len());
            std::hint::black_box(core.set_layout(None).len());
        }
    });
}
