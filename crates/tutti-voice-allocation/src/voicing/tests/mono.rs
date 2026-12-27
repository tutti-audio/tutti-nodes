//! Mono and legato: takeover, the return to a key that is down, and glide.

use super::*;
use tutti_ump::sysex7;
use tutti_universal_sysex::universal::Received;

fn glide_of(c: &[VoiceCommand]) -> Option<Glide> {
    c.iter().find_map(|x| match x {
        VoiceCommand::Start { glide, .. } | VoiceCommand::Retarget { glide, .. } => *glide,
        _ => None,
    })
}

/// A released tail is the channel's voice too: the next note cuts it.
#[test]
fn mono_takes_over_a_released_tail() {
    let mut s = Sim::new(MONO);
    s.note_on(0, 60);
    s.note_off(0, 60);
    let c = s.note_on(0, 62);
    assert!(
        matches!(c[..], [VoiceCommand::Start { steal: Some(v), .. }] if v == voice_id(1)),
        "{c:?}"
    );
}

/// A two-layer mono note: the first key starts both layers; the second
/// takes each over by its tag, in place, with no stray release.
#[test]
fn two_layer_mono_takes_over_layer_by_layer() {
    let p = Pair { group: 0, scope: 0 };
    let mut s = Sim::new(MONO);
    let first = s.note_on_with(0, 60, &p);
    assert_eq!(starts(&first), [(1, None, 0), (2, None, 1)], "{first:?}");
    assert_eq!(first.len(), 2);
    let second = s.note_on_with(0, 62, &p);
    assert_eq!(
        starts(&second),
        [(3, Some(1), 0), (4, Some(2), 1)],
        "{second:?}"
    );
    assert_eq!(
        second.len(),
        2,
        "no release of a voice about to be taken over"
    );
    assert_eq!(s.voices.len(), 2);
}

/// A two-layer legato note: the first key starts both layers; the second
/// moves each by its tag, once.
#[test]
fn two_layer_legato_moves_each_layer_once() {
    let p = Pair { group: 0, scope: 0 };
    let mut s = Sim::new(LEGATO);
    let first = s.note_on_with(0, 60, &p);
    assert_eq!(starts(&first), [(1, None, 0), (2, None, 1)], "{first:?}");
    assert_eq!(first.len(), 2, "no retarget of the fresh voices");
    let second = s.note_on_with(0, 62, &p);
    assert_eq!(
        second,
        [
            VoiceCommand::Retarget {
                id: voice_id(1),
                key: NoteNumber::new(62).unwrap(),
                tune: Semitones::new(0.0),
                own_pitch: None,
                pressure: ControlValue::MIN,
                velocity: Velocity::CENTER,
                glide: None,
            },
            VoiceCommand::Retarget {
                id: voice_id(2),
                key: NoteNumber::new(62).unwrap(),
                tune: Semitones::new(0.0),
                own_pitch: None,
                pressure: ControlValue::MIN,
                velocity: Velocity::CENTER,
                glide: None,
            },
        ]
    );
}

/// A layer the new key lacks is let go, and one it adds starts.
#[test]
fn mono_layers_follow_the_key() {
    struct Lower;
    impl Patch for Lower {
        fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            let key = strike.key;
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag: 0,
            });
            if key.get() < 61 {
                spec(VoiceSpec {
                    group: None,
                    scope: 0,
                    tag: 1,
                });
            }
        }
    }
    let mut s = Sim::new(LEGATO);
    let a = s.note_on_with(0, 60, &Lower);
    assert_eq!(a.len(), 2);
    let b = s.note_on_with(0, 62, &Lower);
    assert_eq!(
        b,
        [
            VoiceCommand::Retarget {
                id: voice_id(1),
                key: NoteNumber::new(62).unwrap(),
                tune: Semitones::new(0.0),
                own_pitch: None,
                pressure: ControlValue::MIN,
                velocity: Velocity::CENTER,
                glide: None,
            },
            release(2)
        ]
    );
}

/// The layer a key keeps is taken over by tag, not by position: a patch
/// whose upper key lacks layer 0 leaves layer 1's voice to layer 1.
#[test]
fn a_layer_is_taken_over_by_its_tag() {
    struct Upper;
    impl Patch for Upper {
        fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
            let key = strike.key;
            if key.get() < 61 {
                spec(VoiceSpec {
                    group: None,
                    scope: 0,
                    tag: 0,
                });
            }
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag: 1,
            });
        }
    }
    let mut s = Sim::new(MONO);
    s.note_on_with(0, 60, &Upper);
    let c = s.note_on_with(0, 62, &Upper);
    assert_eq!(starts(&c), [(3, Some(2), 1)], "{c:?}");
    assert!(c.contains(&release(1)), "{c:?}");
}

/// Last-note priority with a stack of the keys that are down (this crate's rule; MIDI 1.0
/// does not say): letting go the sounding key returns to the most recent
/// one that is down, a mono instrument restarting there. The keys go down
/// in an order in which the most recent one is neither the first, the
/// highest nor the lowest.
#[test]
fn mono_returns_to_the_most_recent_key_that_is_down() {
    let mut s = Sim::new(MONO);
    for key in [60, 72, 64, 67] {
        s.note_on(0, key);
    }
    // Voice 4 sounds key 67. The return is to 64, then 72, then 60.
    for (lifted, returned, voice) in [(67, 64, 4), (64, 72, 5), (72, 60, 6)] {
        let back = s.note_off(0, lifted);
        assert_eq!(back.len(), 1, "{back:?}");
        assert!(
            matches!(back[0], VoiceCommand::Start { key: k, steal: Some(v), .. } if k == NoteNumber::new(returned).unwrap() && v == voice_id(voice)),
            "{back:?}"
        );
    }
    // 60 is the last one down: letting it go releases.
    assert_eq!(s.note_off(0, 60), [release(7)]);
}

/// Legato returns by moving the voice, with that key's own velocity, to the
/// most recent key that is down.
#[test]
fn legato_returns_without_an_attack() {
    let mut s = Sim::new(LEGATO);
    let velocity = |key: u8| Velocity::new(u16::from(key) << 8);
    for key in [60, 72, 64, 67] {
        s.send(
            0,
            ChannelVoice::NoteOn {
                note: NoteNumber::new(key).unwrap(),
                velocity: velocity(key),
                attribute: Attribute::NoAttributeData,
            },
            &One,
        );
    }
    for (lifted, returned) in [(67, 64), (64, 72), (72, 60)] {
        assert_eq!(
            s.note_off(0, lifted),
            [VoiceCommand::Retarget {
                id: voice_id(1),
                key: NoteNumber::new(returned).unwrap(),
                tune: Semitones::new(0.0),
                own_pitch: None,
                pressure: ControlValue::MIN,
                velocity: velocity(returned),
                glide: None,
            }]
        );
    }
    assert_eq!(s.note_off(0, 60), [release(1)]);
}

/// A key down under the sounding one is let go with no sound change, and
/// the sounding one's release then releases.
#[test]
fn a_key_under_the_top_is_let_go_silently() {
    let mut s = Sim::new(LEGATO);
    s.note_on(0, 60);
    s.note_on(0, 64);
    assert!(s.note_off(0, 60).is_empty());
    assert_eq!(s.note_off(0, 64), [release(1)]);
}

/// M2-104 section 7.4.2: a note's attribute is its Note On's, so a key that
/// is down when a Mono channel returns to it starts with its Attribute Pitch
/// 7.9 again.
#[test]
fn a_key_returned_to_keeps_its_note_on_attribute() {
    let pitch = Pitch::from_q7_9((72 << 9) | 256);
    let mut s = Sim::new(MONO);
    s.send(
        0,
        ChannelVoice::NoteOn {
            note: NoteNumber::new(60).unwrap(),
            velocity: Velocity::CENTER,
            attribute: Attribute::Pitch7_9(pitch),
        },
        &One,
    );
    s.note_on(0, 62);
    let back = s.note_off(0, 62);
    assert!(
        matches!(
            back[..],
            [
                VoiceCommand::Start { own_pitch: Some(told), .. }
            ] if told == Semitones::new(72.5)
        ),
        "{back:?}"
    );
}

/// A voice the instrument ended (a sampler's, at its sample's end) is not
/// returned to: the return starts a fresh voice, in both mono modes.
#[test]
fn a_return_never_names_a_voice_the_instrument_ended() {
    // The sounding voice: legato moved voice 1, mono started voice 2.
    for (rules, sounding) in [(LEGATO, 1), (MONO, 2)] {
        let mut s = Sim::new(rules);
        s.note_on(0, 60);
        s.note_on(0, 64);
        s.end(voice_id(sounding));
        let c = s.note_off(0, 64);
        assert!(
            matches!(c[..], [VoiceCommand::Start { key: k, steal: None, .. }] if k == NoteNumber::new(60).unwrap()),
            "{:?}: {c:?}",
            rules.mode
        );
    }
}

/// A mono note of an exclusive class ends the others of its class even when
/// it takes its own channel's voice over in place.
#[test]
fn a_mono_takeover_still_ends_its_exclusive_class() {
    let mut s = Sim::new(MONO.with_exclusive_groups(true));
    s.note_on(0, 60);
    s.note_on_with(1, 62, &Grouped { scope: 5 });
    let c = s.note_on_with(0, 64, &Grouped { scope: 5 });
    assert!(c.contains(&VoiceCommand::Damp(voice_id(2))), "{c:?}");
    assert!(
        c.iter()
            .any(|x| matches!(x, VoiceCommand::Start { steal: Some(v), .. } if *v == voice_id(1))),
        "the takeover itself is not cut: {c:?}"
    );
}

/// A Portamento Control that names a releasing key moves that voice to the new
/// key, with no new attack (MIDI 1.0 p.16).
#[test]
fn a_portamento_control_moves_a_releasing_voice_of_its_source() {
    let mut s = Sim::new(MONO);
    s.note_on(0, 60);
    s.note_off(0, 60);
    s.control_change(0, 84, 60);
    let c = s.note_on(0, 64);
    assert!(
        c.iter()
            .any(|x| matches!(x, VoiceCommand::Retarget { id, .. } if *id == voice_id(1))),
        "{c:?}"
    );
    assert_eq!(starts(&c), [], "{c:?}");
}

/// A glide takes the time of the channel's Portamento Time: at CC 5 = 0, the
/// fastest rate of GM2 section 3.3.3's figure (1,000 cent/msec), 400 cents
/// take 0.4 ms.
#[test]
fn a_portamento_control_glides_at_the_fastest_time_by_default() {
    let mut s = Sim::new(POLY);
    s.control_change(0, 84, 60);
    let glide = glide_of(&s.note_on(0, 64)).expect("the note glides");
    assert_eq!(glide.time, Seconds::new(0.0004), "{glide:?}");
}

/// GM2 section 3.3.3's rate gives the interval its time: at CC 5 = 127 (0.01
/// cent/msec, the figure's slowest) a semitone takes 10 s; and at 0 (1,000
/// cent/msec) an octave takes 1.2 ms.
#[test]
fn a_glide_takes_the_time_cc_5_sets() {
    let mut s = Sim::new(POLY);
    s.control_change(0, 65, 127);
    s.note_on(0, 62);
    s.control_change(0, 5, 127);
    let g = glide_of(&s.note_on(0, 63)).expect("on");
    assert!((g.time.get() - 10.0).abs() < 1e-3, "{g:?}");
    s.control_change(0, 5, 0);
    let g = glide_of(&s.note_on(0, 75)).expect("on");
    assert_eq!(g.time, Seconds::new(0.0012), "{g:?}");
}

/// A Portamento Time that Controller Destination Setting routes acts at its start (General MIDI 2
/// section 4.6.2), so a glide takes the time it takes on a channel that was sent none.
#[test]
fn a_routed_portamento_time_glides_at_its_start_value() {
    let glide = |routed: bool| {
        let mut s = Sim::new(POLY);
        s.control_change(0, 65, 127);
        s.control_change(0, 5, 100);
        if routed {
            // CA-022: CC 5 to a Pitch Control of 40H, which moves nothing.
            let bytes = [0xF0, 0x7F, 0x7F, 0x09, 0x03, 0x00, 0x05, 0x00, 0x40, 0xF7];
            let message =
                sysex7::Message::try_from(&bytes[..]).expect("a System Exclusive message");
            let mut reader = universal::Reader::new(Group::MIN, DeviceId::DEFAULT);
            for packet in message.packets(Group::MIN) {
                if let Some(Received::Message(heard)) = reader.push(packet) {
                    s.core.apply_universal(heard);
                }
            }
        }
        s.note_on(0, 60);
        glide_of(&s.note_on(0, 72)).expect("a glide").time
    };
    let mut plain = Sim::new(POLY);
    plain.control_change(0, 65, 127);
    plain.note_on(0, 60);
    let start = glide_of(&plain.note_on(0, 72)).expect("a glide").time;
    assert!(glide(false) > start);
    assert_eq!(glide(true), start);
}
