//! What a Note Off and the receiver's events do to a note's voices.

use super::*;

/// What the receiver says of a note reaches each of its voices: a release
/// with the Note Off's velocity (the centre one when a note had no Note
/// Off), a recapture, a move that names the voice and a cut.
#[test]
fn each_receiver_event_becomes_a_command_for_the_notes_voices() {
    let pair = Pair { group: 0, scope: 0 };
    let mut s = Sim::new(POLY.with_redamper(true));
    s.note_on_with(0, 60, &pair);
    let off = ChannelVoice::NoteOff {
        note: NoteNumber::new(60).unwrap(),
        velocity: Velocity::new(0x1234),
        attribute: Attribute::NoAttributeData,
    };
    s.control_change(0, 64, 127);
    assert_eq!(s.send(0, off, &pair), []);
    assert_eq!(s.core.phase(voice_id(2)), Some(Phase::Pedal));
    let released = |n| VoiceCommand::Release {
        id: voice_id(n),
        velocity: Velocity::new(0x1234),
    };
    assert_eq!(s.control_change(0, 64, 0), [released(1), released(2)]);
    assert_eq!(
        s.control_change(0, 64, 127),
        [
            VoiceCommand::Recapture(voice_id(1)),
            VoiceCommand::Recapture(voice_id(2))
        ]
    );
    s.control_change(0, 84, 60);
    let moved = s.note_on_with(0, 64, &pair);
    assert!(
        matches!(
            moved[..],
            [
                VoiceCommand::Retarget { id: first, .. },
                VoiceCommand::Retarget { id: second, .. }
            ] if first == voice_id(1) && second == voice_id(2)
        ),
        "{moved:?}"
    );
    s.control_change(0, 64, 0);
    assert_eq!(s.control_change(0, 123, 0), [release(1), release(2)]);
    assert_eq!(
        s.control_change(0, 120, 0),
        [
            VoiceCommand::Cut(voice_id(1)),
            VoiceCommand::Cut(voice_id(2))
        ]
    );
}

/// A strike whose voice another took has nothing to release, so a Note Off of
/// its key is for the next strike that sounds.
#[test]
fn a_note_off_skips_a_strike_whose_voice_was_taken() {
    let mut s = Sim::new(
        POLY.with_retrigger(Retrigger::Layer)
            .with_polyphony(NonZeroUsize::new(1).unwrap()),
    );
    s.note_on(0, 60);
    s.note_on(0, 60);
    assert_eq!(s.note_off(0, 60), [release(2)]);
    assert_eq!(s.note_off(0, 60), []);
}

/// A note the core released (Replace) is kept open by nothing: `holds` agrees
/// with `phase`.
#[test]
fn nothing_keeps_a_replaced_note_open() {
    let mut s = Sim::new(POLY);
    s.note_on(0, 60);
    s.note_on(0, 60);
    assert_eq!(s.core.phase(voice_id(1)), Some(Phase::Releasing));
    assert_eq!(s.core.holds(voice_id(1)), None);
    assert!(s.core.holds(voice_id(2)).is_some_and(|h| h.is_key_down()));
}

/// A Note Off ends one strike, and with it every voice of the strike.
#[test]
fn a_note_off_releases_every_voice_of_one_strike() {
    let pair = Pair { group: 0, scope: 0 };
    let mut s = Sim::new(POLY.with_retrigger(Retrigger::Layer));
    s.note_on_with(0, 60, &pair);
    s.note_on_with(0, 60, &pair);
    assert_eq!(s.note_off(0, 60), [release(1), release(2)]);
    assert_eq!(s.note_off(0, 60), [release(3), release(4)]);
    assert_eq!(s.note_off(0, 60), []);
}
