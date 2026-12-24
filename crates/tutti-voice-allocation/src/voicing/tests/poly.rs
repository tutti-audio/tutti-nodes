//! Allocation: stealing, layers, exclusive groups and the tables' capacity.

use super::*;

/// A patch that starts `.0` voices for every note.
struct Layers(u32);

impl Patch for Layers {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        for tag in 0..self.0 {
            spec(VoiceSpec {
                group: None,
                scope: 0,
                tag,
            });
        }
    }
}

/// Only a note message asks about voices: a controller, a bend and a
/// pressure never call the lookup.
#[test]
fn only_a_note_message_asks_about_voices() {
    let mut core = VoiceAllocator::new(POLY);
    let ch = MidiChannel::new(0).unwrap();
    let never = |_: VoiceId| -> Option<Amplitude> { panic!("asked") };
    core.receive(
        ch,
        ChannelVoice::ControlChange {
            controller: ControllerNumber::new(64).unwrap(),
            value: ControlValue::new(1 << 31),
        },
        &One,
        never,
    );
    core.receive(
        ch,
        ChannelVoice::PitchBend(BendValue::new(1 << 31)),
        &One,
        never,
    );
    core.receive(
        ch,
        ChannelVoice::ChannelPressure(ControlValue::new(1 << 31)),
        &One,
        never,
    );
}

/// A voice the lookup no longer knows is gone from the core's table, so its
/// slot is free again.
#[test]
fn a_voice_the_instrument_dropped_frees_its_slot() {
    let mut s = Sim::new(POLY);
    for k in 60..64 {
        s.note_on(0, k);
    }
    s.end(voice_id(1));
    let c = s.note_on(0, 70);
    assert!(
        matches!(c[0], VoiceCommand::Start { steal: None, .. }),
        "{c:?}"
    );
}

#[test]
fn the_oldest_gives_way_when_full() {
    let mut s = Sim::new(POLY);
    for k in 60..64 {
        s.note_on(0, k);
    }
    let c = s.note_on(0, 64);
    assert_eq!(c.len(), 1);
    assert!(matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(1)));
}

/// A strike starts at most `MAX_SPECS` (32) voices, and a patch that asks
/// for more is cut short, in the order it named them. The figure is this crate's
/// (the SoundFont 2.04 specification sets no limit on the layers of a note;
/// the largest note of the TimGM6mb font is 6, measured). A patch of 32
/// layers is whole.
#[test]
fn a_strike_starts_at_most_the_cap_and_a_patch_within_it_is_whole() {
    let rules = POLY.with_polyphony(NonZeroUsize::new(64).unwrap());
    let tags = |c: &[VoiceCommand]| -> Vec<u32> {
        c.iter()
            .filter_map(|c| match c {
                VoiceCommand::Start { spec, .. } => Some(spec.tag),
                _ => None,
            })
            .collect()
    };
    let mut s = Sim::new(rules);
    let started = tags(&s.note_on_with(0, 60, &Layers(40)));
    assert_eq!(started, (0..32).collect::<Vec<_>>());
    let mut s = Sim::new(rules);
    let started = tags(&s.note_on_with(0, 60, &Layers(32)));
    assert_eq!(started.len(), 32);
}

#[test]
fn a_released_voice_gives_way_before_a_sounding_one() {
    let mut s = Sim::new(POLY);
    for k in 60..64 {
        s.note_on(0, k);
    }
    s.note_off(0, 63);
    let c = s.note_on(0, 64);
    assert!(
        matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(4)),
        "{c:?}"
    );
}

#[test]
fn never_drops_the_note_and_disturbs_nothing() {
    let mut s = Sim::new(POLY.with_steal(Steal::Never));
    for k in 60..64 {
        s.note_on(0, k);
    }
    assert!(s.note_on(0, 64).is_empty());
    assert_eq!(s.voices.len(), 4);
}

#[test]
fn each_order_picks_its_voice() {
    for (order, want) in [
        (Order::Oldest, 1),
        (Order::Newest, 4),
        (Order::HighestNote, 4),
        (Order::LowestNote, 1),
    ] {
        let mut s = Sim::new(POLY.with_steal(Steal::By(order)));
        for k in 60..64 {
            s.note_on(0, k);
        }
        let c = s.note_on(0, 70);
        assert!(
            matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(want)),
            "{order:?} {c:?}"
        );
    }
    // Quietest: the voice with the lowest level; among released ones too.
    let mut s = Sim::new(POLY.with_steal(Steal::By(Order::Quietest)));
    for k in 60..64 {
        s.note_on(0, k);
    }
    s.voices[2].level = Amplitude::new(0.1).unwrap();
    let c = s.note_on(0, 70);
    assert!(
        matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(3)),
        "{c:?}"
    );
    let mut s = Sim::new(POLY);
    for k in 60..64 {
        s.note_on(0, k);
    }
    s.note_off(0, 60);
    s.note_off(0, 62);
    s.voices[2].level = Amplitude::new(0.1).unwrap();
    let c = s.note_on(0, 70);
    assert!(
        matches!(c[0], VoiceCommand::Start { steal: Some(v), .. } if v == voice_id(3)),
        "the quieter of the released ones: {c:?}"
    );
}

/// A strike never takes a voice it started itself: at a full pool a pair
/// whose first voice took the last slot drops its second.
#[test]
fn a_strike_does_not_steal_its_own_voices() {
    let mut s = Sim::new(POLY.with_polyphony(NonZeroUsize::new(3).unwrap()));
    s.note_on(0, 60);
    s.note_on(0, 62);
    let c = s.note_on_with(0, 64, &Pair { group: 0, scope: 0 });
    let starts: Vec<_> = c
        .iter()
        .filter_map(|x| match x {
            VoiceCommand::Start { steal, .. } => Some(*steal),
            _ => None,
        })
        .collect();
    assert_eq!(starts, [None, Some(voice_id(1))], "{c:?}");
    assert!(
        s.voices.iter().any(|v| v.id == voice_id(4)),
        "the first layer lives"
    );
}

#[test]
fn replace_releases_the_earlier_strike_and_layer_keeps_it() {
    let mut s = Sim::new(POLY);
    s.note_on(0, 60);
    let c = s.note_on(0, 60);
    assert_eq!(c[0], release(1));
    assert!(matches!(c[1], VoiceCommand::Start { steal: None, .. }));
    let mut s = Sim::new(POLY.with_retrigger(Retrigger::Layer));
    s.note_on(0, 60);
    let c = s.note_on(0, 60);
    assert_eq!(c.len(), 1);
    assert!(matches!(c[0], VoiceCommand::Start { .. }));
    // A note-off each then ends the two strikes, the oldest first.
    assert_eq!(s.note_off(0, 60), [release(1)]);
    assert_eq!(s.note_off(0, 60), [release(2)]);
}

#[test]
fn a_note_is_as_many_voices_as_the_patch_says() {
    let mut s = Sim::new(POLY);
    let c = s.note_on_with(0, 60, &Pair { group: 0, scope: 0 });
    assert_eq!(c.len(), 2);
    assert_eq!(s.note_off(0, 60).len(), 2);
}

/// The scope of an exclusive class is the whole preset (8.1.2, generator
/// 57, Read): a note of the class ends the sounding notes of that class
/// in the same preset, whichever channel plays them. Two channels playing
/// one preset share it.
#[test]
fn an_exclusive_group_ends_its_scopes_others_on_any_channel() {
    let mut s = Sim::new(EXCLUSIVE);
    s.note_on_with(1, 60, &Grouped { scope: 5 });
    let c = s.note_on_with(0, 62, &Grouped { scope: 5 });
    assert_eq!(c[0], VoiceCommand::Damp(voice_id(1)), "{c:?}");
}

/// The same group number in another preset is another group.
#[test]
fn a_group_number_means_nothing_across_scopes() {
    let mut s = Sim::new(EXCLUSIVE);
    s.note_on_with(0, 60, &Grouped { scope: 5 });
    let c = s.note_on_with(0, 62, &Grouped { scope: 6 });
    assert!(
        !c.iter().any(|x| matches!(x, VoiceCommand::Damp(_))),
        "{c:?}"
    );
}

/// The voices one strike starts (a stereo pair, both of one class) do not
/// end each other; the next strike ends both.
#[test]
fn the_voices_of_one_strike_do_not_end_each_other() {
    let mut s = Sim::new(EXCLUSIVE);
    let pair = Pair { group: 7, scope: 5 };
    let c = s.note_on_with(0, 60, &pair);
    assert!(
        !c.iter().any(|x| matches!(x, VoiceCommand::Damp(_))),
        "{c:?}"
    );
    assert_eq!(s.voices.len(), 2);
    let c = s.note_on_with(0, 62, &pair);
    let damps: Vec<_> = c
        .iter()
        .filter(|x| matches!(x, VoiceCommand::Damp(_)))
        .collect();
    assert_eq!(damps.len(), 2, "{c:?}");
    // A damp is a release, not a cut: all four voices still exist.
    assert_eq!(s.voices.len(), 4);
    // Told once: a third strike damps only the second's pair.
    let c = s.note_on_with(0, 64, &pair);
    let damps: Vec<_> = c
        .iter()
        .filter(|x| matches!(x, VoiceCommand::Damp(_)))
        .collect();
    assert_eq!(damps.len(), 2, "{c:?}");
}

/// The rapid termination of an exclusive class is a release of the
/// instrument's own choosing (SF2 2.04 section 8.1.2, generator 57), told
/// once: a damped voice counts as released, so a later note-off, pedal or
/// All Notes Off has nothing to release in it, a panic still cuts it, and
/// it is the first to give way when the pool is full.
#[test]
fn a_damped_voice_counts_as_released_and_is_told_once() {
    let mut s = Sim::new(EXCLUSIVE.with_polyphony(NonZeroUsize::new(2).unwrap()));
    s.note_on_with(0, 60, &Grouped { scope: 5 });
    let c = s.note_on_with(0, 62, &Grouped { scope: 5 });
    assert_eq!(c[0], VoiceCommand::Damp(voice_id(1)), "{c:?}");
    assert!(
        s.note_off(0, 60).is_empty(),
        "a damped voice has nothing left to release"
    );
    let c = s.note_on_with(0, 64, &Grouped { scope: 5 });
    assert_eq!(
        c.iter()
            .filter(|x| matches!(x, VoiceCommand::Damp(_)))
            .count(),
        1,
        "only the second voice is damped now: {c:?}"
    );
    // Full pool (2): the third strike took the first voice's slot (a
    // released one goes first), so the second is damped and the third is
    // down; a fourth takes the second, never the third, which is down.
    let c = s.note_on_with(0, 65, &One);
    assert!(
        c.iter().any(
            |x| matches!(x, VoiceCommand::Start { steal: Some(v), .. } if *v == voice_id(1) || *v == voice_id(2))
        ),
        "a released voice gives way: {c:?}"
    );
    assert!(
        !c.iter()
            .any(|x| matches!(x, VoiceCommand::Start { steal: Some(v), .. } if *v == voice_id(3))),
        "the voice that is down stays: {c:?}"
    );
}

/// Liveness is read when a note starts: a voice that ended is forgotten
/// then, its slot is free for the new note, and a command that named it
/// in between was for a voice the instrument no longer has.
#[test]
fn a_voice_that_ended_is_forgotten_when_the_next_note_starts() {
    let mut s = Sim::new(POLY);
    for k in 60..64 {
        s.note_on(0, k);
    }
    s.note_off(0, 60);
    s.end(voice_id(1));
    // A pedal lifting still names nothing it should not: 1 is already released.
    let c = s.note_on(0, 64);
    assert!(
        matches!(c[0], VoiceCommand::Start { steal: None, .. }),
        "{c:?}"
    );
    assert!(
        s.note_off(0, 60).is_empty(),
        "nothing left of the ended voice"
    );
}

/// The core allocates nothing after `new`: its tables never outgrow their
/// capacity.
#[test]
fn receive_never_grows_its_tables() {
    let mut s = Sim::new(POLY);
    let (n, o, r) = (
        s.core.notes.capacity(),
        s.core.out.capacity(),
        s.core.retired.capacity(),
    );
    for i in 0..200u8 {
        s.note_on(i % 2, 40 + i % 30);
        if i % 3 == 0 {
            s.note_off(i % 2, 40 + (i + 5) % 30);
        }
        if i % 7 == 0 {
            s.control_change(i % 2, 123, 0);
        }
        if i % 11 == 0 {
            s.control_change(i % 2, 64, 127 * (i % 2));
        }
    }
    assert_eq!(
        (
            s.core.notes.capacity(),
            s.core.out.capacity(),
            s.core.retired.capacity()
        ),
        (n, o, r)
    );
}

/// Every note has a per-note id of its own, above the ids a (channel,
/// note) pair names: two notes on one number differ, and a reset reuses
/// none.
#[test]
fn every_note_takes_a_per_note_id_of_its_own() {
    let mut s = Sim::new(POLY);
    let mut seen = Vec::new();
    for i in 0..300u32 {
        if i == 150 {
            s.core.reset();
        }
        s.note_on(0, 60);
        let newest = s.core.notes.iter().max_by_key(|n| n.id).unwrap().note;
        assert!(newest > NoteId::MAX_CHANNEL_NOTE);
        assert!(!seen.contains(&newest), "strike {i}");
        seen.push(newest);
    }
}
