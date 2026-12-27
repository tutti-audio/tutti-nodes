//! What a channel is told: per-note values, registered parameters, roles and drum sets.

use super::*;

/// 60.0 as a Registered Per-Note Controller #3 word (Q7.25).
const PITCH_60: u32 = 60 << 25;

fn per_note_controller(
    sim: &mut Sim,
    channel: u8,
    key: u8,
    controller: RegisteredPerNoteController,
    value: u32,
) {
    let commands = sim.send(
        channel,
        ChannelVoice::RegisteredPerNoteController {
            note: NoteNumber::new(key).unwrap(),
            controller: MaybeReserved::Value(controller),
            value: ControlValue::new(value),
        },
        &One,
    );
    assert!(
        commands
            .iter()
            .all(|command| matches!(command, VoiceCommand::Control { .. }))
    );
}

fn registered(index: u8, value: u32) -> ChannelVoice {
    ChannelVoice::RegisteredController {
        controller: Rpn::new(U7::MIN, U7::new(index).unwrap()),
        value: ControlValue::new(value),
    }
}

/// A Per-Note Pitch Bend of `key`.
fn per_note_bend(key: u8, value: u32) -> ChannelVoice {
    ChannelVoice::PerNotePitchBend {
        note: NoteNumber::new(key).unwrap(),
        value: BendValue::new(value),
    }
}

/// The voices told a per-note value.
fn controlled(commands: &[VoiceCommand]) -> Vec<VoiceId> {
    commands
        .iter()
        .filter_map(|command| match command {
            VoiceCommand::Control { id, .. } => Some(*id),
            _ => None,
        })
        .collect()
}

/// Two layers on the keys below 62, one above.
struct Split;

impl Patch for Split {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        let key = strike.key;
        for tag in 0..if key.get() < 62 { 2 } else { 1 } {
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag,
            });
        }
    }
}

/// The Standard Set's hi-hats, which General MIDI 2 names a group, and a
/// bass drum and snare that only this patch names one.
struct Kit;

impl Patch for Kit {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        let key = strike.key;
        let group = if matches!(key.get(), 42 | 46) { 1 } else { 2 };
        spec(VoiceSpec {
            group: NonZeroU16::new(group),
            scope: 0,
            tag: 0,
        });
    }
}

/// A MIDI 1.0 registered parameter is read by `translate` as the MIDI 2.0
/// message `receive` takes (M2-104 Appendix D.3.3).
#[test]
fn a_translated_midi1_registered_parameter_retunes_its_channel() {
    let mut s = Sim::new(POLY);
    let channel = MidiChannel::MIN;
    s.send(0, ChannelVoice::PitchBend(BendValue::MAX), &One);
    // RPN 00/00, then its Data Entry MSB: 12 semitones.
    let mut told = None;
    for (number, value) in [(101, 0), (100, 0), (6, 12)] {
        let message = channel_voice::Message::ControlChange {
            controller: ControllerNumber::new(number).unwrap(),
            value: U7::new(value).unwrap(),
        };
        if let Some(voice) = s.core.translate(channel, message) {
            told = Some(s.send(0, voice, &One));
        }
    }
    let retune = VoiceCommand::Retune {
        channel,
        bend: Semitones::new(12.0),
    };
    assert_eq!(told, Some(vec![retune]));
}

/// A MIDI 2.0 Note On at velocity 0 is a Note On (M2-104 section 7.4.2), and
/// its voice starts with that velocity, for the instrument's curve to read.
#[test]
fn a_midi2_note_on_at_velocity_zero_starts_a_voice() {
    let mut s = Sim::new(POLY);
    let on = ChannelVoice::NoteOn {
        note: NoteNumber::new(62).unwrap(),
        velocity: Velocity::MIN,
        attribute: Attribute::NoAttributeData,
    };
    let c = s.send(0, on, &One);
    assert!(
        matches!(c[..], [VoiceCommand::Start { velocity, .. }] if velocity == Velocity::MIN),
        "{c:?}"
    );
}

/// M2-104 section 7.4.15.2: a value is for the note, and a note a patch
/// makes of several voices is one note: every voice of the strike takes it.
#[test]
fn every_voice_of_a_strike_takes_the_per_note_value() {
    let mut s = Sim::new(POLY);
    per_note_controller(
        &mut s,
        0,
        5,
        RegisteredPerNoteController::Pitch7_25,
        PITCH_60,
    );
    let c = s.note_on_with(0, 5, &Pair { group: 0, scope: 0 });
    let pitched: Vec<_> = c
        .iter()
        .filter_map(|command| match *command {
            VoiceCommand::Start { id, own_pitch, .. } => Some((id, own_pitch)),
            _ => None,
        })
        .collect();
    let told = Some(Semitones::new(60.0));
    assert_eq!(pitched, [(voice_id(1), told), (voice_id(2), told)], "{c:?}");
}

/// CA-026: RPN 5 scales Control Change 1; GM2 section 3.3.2 has the depth of
/// change at the maximum value be the Modulation Depth Range, section 3.4.4:
/// default +/-50 cents, and MSB 01H with LSB 00H is one semitone.
#[test]
fn the_modulation_depth_range_scales_the_wheel() {
    let mut s = Sim::new(POLY);
    s.control_change(0, 1, 127);
    s.control_change(0, 33, 127);
    let depth = |s: &Sim| {
        let c = s.core.channel(MidiChannel::new(0).unwrap());
        modulation_depth(c.modulation(), c.modulation_depth_range()).get()
    };
    assert_eq!(depth(&s), 50.0);
    s.send(0, registered(5, 1 << 25), &One);
    assert_eq!(depth(&s), 100.0);
}

/// A damped voice still sounds, so it follows its number's per-note values
/// (M2-104 section 7.4.5, p. 51) until the instrument no longer has it. It
/// is no Portamento Control's source: the note that names its key starts.
#[test]
fn a_damped_voice_follows_its_per_note_values_until_it_ends() {
    let mut s = Sim::new(POLY.with_exclusive_groups(true));
    let class = Grouped { scope: 0 };
    s.note_on_with(0, 60, &class);
    let damped = s.note_on_with(0, 62, &class);
    assert_eq!(damped[0], VoiceCommand::Damp(voice_id(1)));
    let bent = s.send(0, per_note_bend(60, 0xC000_0000), &One);
    assert_eq!(controlled(&bent), [voice_id(1)]);
    s.control_change(0, 84, 60);
    let next = s.note_on(0, 64);
    assert!(
        matches!(next[0], VoiceCommand::Start { glide: Some(_), .. }),
        "{next:?}"
    );
    s.end(voice_id(1));
    s.note_on(0, 65);
    let bent = s.send(0, per_note_bend(60, 0x4000_0000), &One);
    assert_eq!(controlled(&bent), []);
}

/// A layer the new key of a mono or legato channel lacks is released and
/// still sounds, so it follows the per-note values of the number it was
/// struck on (M2-104 section 7.4.5, p. 51).
#[test]
fn a_released_layer_follows_the_per_note_values_of_its_number() {
    for rules in [MONO, LEGATO] {
        let mut s = Sim::new(rules);
        s.note_on_with(0, 60, &Split);
        s.note_on_with(0, 62, &Split);
        let bent = s.send(0, per_note_bend(60, 0xC000_0000), &Split);
        assert_eq!(controlled(&bent), [voice_id(2)], "{:?}", rules.mode);
    }
}

/// A Program Change that switches a channel's role is told, once.
#[test]
fn a_program_change_that_switches_a_channels_role_is_told() {
    let channel = MidiChannel::new(10).unwrap();
    let mut s = Sim::new(POLY);
    let percussion = program_change(0, Some(PERCUSSION_BANK));
    let told = VoiceCommand::Role {
        channel,
        role: Role::Rhythm,
    };
    assert_eq!(s.send(10, percussion, &One), [told]);
    assert_eq!(s.core.role(channel), Role::Rhythm);
    assert_eq!(s.send(10, percussion, &One), []);
    // Channel 1 is not one that switches.
    assert_eq!(s.send(0, percussion, &One), []);
}

/// Bank 78H switches the channels the rules name, and no other (GM2
/// section 3.3.1).
#[test]
fn the_switchable_channels_are_the_rules() {
    let third = MidiChannel::new(2).unwrap();
    let tenth = MidiChannel::new(9).unwrap();
    let percussion = program_change(0, Some(PERCUSSION_BANK));
    for (rules, switched, kept) in [
        (POLY, tenth, third),
        (
            POLY.with_switchable_channels([third].into_iter().collect()),
            third,
            tenth,
        ),
    ] {
        let mut s = Sim::new(rules);
        assert_eq!(
            s.send(switched.get(), percussion, &One),
            [VoiceCommand::Role {
                channel: switched,
                role: Role::Rhythm,
            }]
        );
        assert_eq!(s.send(kept.get(), percussion, &One), []);
        assert_eq!(s.core.role(kept), Role::Melody);
    }
}

/// General MIDI 2 section 2.8.1: on a Rhythm Channel a note of an exclusive
/// percussion group mutes the group's sounding notes, with the patch's
/// groups on or off. The voice is cut once, and the patch's group of the
/// same keys finds nothing left to damp; a group the patch adds is damped
/// as any is.
#[test]
fn a_drum_sets_exclusive_group_is_cut_and_only_a_patchs_own_group_is_damped() {
    for rules in [POLY, EXCLUSIVE] {
        let patch_groups = rules.exclusive_groups;
        let mut s = Sim::new(rules.with_rhythm_channels(drum_channels()));
        let open = s.note_on_with(9, 46, &Kit);
        assert!(matches!(open[..], [VoiceCommand::Start { .. }]), "{open:?}");
        let closed = s.note_on_with(9, 42, &Kit);
        assert!(
            matches!(closed[..], [VoiceCommand::Cut(id), VoiceCommand::Start { .. }]
                if id == voice_id(1)),
            "{closed:?}"
        );
        s.note_on_with(9, 36, &Kit);
        let snare = s.note_on_with(9, 38, &Kit);
        if patch_groups {
            assert!(
                matches!(snare[..], [VoiceCommand::Damp(id), VoiceCommand::Start { .. }]
                    if id == voice_id(3)),
                "{snare:?}"
            );
        } else {
            assert!(
                matches!(snare[..], [VoiceCommand::Start { .. }]),
                "{snare:?}"
            );
        }
    }
}

/// The Drum Set a Program Change chooses says which keys a Note Off ends
/// (GM2 section 2.8.1: note 88 of the Orchestra Set), so it reaches the
/// receiver.
#[test]
fn a_drum_sets_program_change_says_which_keys_a_note_off_ends() {
    let mut s = Sim::new(POLY.with_rhythm_channels(drum_channels()));
    s.note_on(9, 88);
    assert_eq!(s.note_off(9, 88), []);
    s.send(9, program_change(ORCHESTRA_SET.get(), None), &One);
    s.note_on(9, 88);
    assert_eq!(s.note_off(9, 88), [release(2)]);
}

/// What a note already has when it starts is in its start, or in the move to its key: the
/// pressure its number was pressed to before it, with no Control for it after.
#[test]
fn a_start_says_the_pressure_the_note_already_has() {
    let press = |note: u8| ChannelVoice::PolyPressure {
        note: NoteNumber::new(note).unwrap(),
        value: ControlValue::MAX,
    };
    let pressures = |commands: &[VoiceCommand]| -> Vec<ControlValue> {
        commands
            .iter()
            .map(|command| match *command {
                VoiceCommand::Start { pressure, .. } | VoiceCommand::Retarget { pressure, .. } => {
                    pressure
                }
                _ => panic!("not a start or a move: {command:?}"),
            })
            .collect()
    };

    let mut s = Sim::new(LEGATO);
    s.send(0, press(60), &One);
    let started = s.note_on(0, 60);
    assert_eq!(pressures(&started), [ControlValue::MAX]);

    s.send(0, press(64), &One);
    let moved = s.note_on(0, 64);
    assert!(
        matches!(moved[..], [VoiceCommand::Retarget { .. }]),
        "{moved:?}"
    );
    assert_eq!(pressures(&moved), [ControlValue::MAX]);
}
