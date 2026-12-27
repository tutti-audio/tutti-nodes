//! The step clock, [`Arpeggiator`] and [`NoteRepeat`].

use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi_effects::{
    ArpSettings, Arpeggiator, MIN_STEP, NoteRepeat, Pattern, RepeatSettings, StepClock, StepTiming,
};
use tutti_midi1::system;
use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, Losses, Normalized};

use crate::common::{control, midi2, off, on, on_at_pitch};
use crate::player::*;

fn steps_of(timing: StepTiming<'_>, end: u64, block: u64) -> Vec<(u64, i64)> {
    let mut clock = StepClock::new();
    let mut steps = Vec::new();
    let mut start = 0;
    while start < end {
        let next = (start + block).min(end);
        let span = Frame::new(start)..Frame::new(next);
        while let Some(step) = clock.next_step(timing, span.clone()) {
            steps.push((step.at.get(), step.index));
        }
        start = next;
    }
    steps
}

/// The frames of `next_grid_frame` before `end`, from frame 0.
fn grid_frames(transport: &Transport, division: f64, end: u64) -> Vec<u64> {
    let mut frames = Vec::new();
    let mut from = Frame::new(0);
    while let Some(at) = transport.next_grid_frame(BeatDuration::new(division), from) {
        if at.get() >= end {
            break;
        }
        frames.push(at.get());
        from = Frame::new(at.get() + 1);
    }
    frames
}

#[test]
fn step_frames_are_the_grid_frames_under_a_tempo_change() {
    let map = TempoMap::new([
        TempoPoint::step(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(2.0), Bpm::new(60.0).unwrap()),
    ])
    .unwrap();
    let transport = playing(stopped(map, MeterMap::default()), 0, 0.0);
    let timing = StepTiming::Synced {
        transport: &transport,
        division: BeatDuration::new(1.0),
    };
    let steps = steps_of(timing, 200_000, 333);
    // Two beats of 24 000 frames, then beats of 48 000.
    assert_eq!(
        steps,
        [
            (0, 0),
            (24_000, 1),
            (48_000, 2),
            (96_000, 3),
            (144_000, 4),
            (192_000, 5)
        ]
    );
    let frames: Vec<u64> = steps.iter().map(|s| s.0).collect();
    assert_eq!(frames, grid_frames(&transport, 1.0, 200_000));
}

#[test]
fn step_frames_are_the_grid_frames_under_a_meter_change() {
    let meter = MeterMap::new([
        MeterChange::new(Beat::ZERO, TimeSignature::from_numbers(4, 4).unwrap()),
        MeterChange::new(Beat::new(6.0), TimeSignature::from_numbers(3, 4).unwrap()),
    ])
    .unwrap();
    let transport = playing(stopped(tempo(120.0), meter), 0, 0.0);
    let timing = StepTiming::Synced {
        transport: &transport,
        division: BeatDuration::new(4.0),
    };
    let frames: Vec<u64> = steps_of(timing, 300_000, 512).iter().map(|s| s.0).collect();
    // Lines at beats 0, 4, then the change at 6 and every four beats from it.
    assert_eq!(frames, [0, 96_000, 144_000, 240_000]);
    assert_eq!(frames, grid_frames(&transport, 4.0, 300_000));
}

#[test]
fn a_free_clock_keeps_fractions_of_a_frame() {
    let timing = StepTiming::Free {
        rate: Hz::new(7.0),
        sample_rate: RATE,
    };
    let frames: Vec<u64> = steps_of(timing, 48_001, 100).iter().map(|s| s.0).collect();
    // The first frame at or after k * 48000 / 7.
    let expected: Vec<u64> = (0..8u64).map(|k| (k * 48_000).div_ceil(7)).collect();
    assert_eq!(frames, expected);
}

#[test]
fn two_steps_are_at_least_the_smallest_distance_apart() {
    let free = StepTiming::Free {
        rate: Hz::new(1e9),
        sample_rate: RATE,
    };
    let transport = rolling();
    let synced = StepTiming::Synced {
        transport: &transport,
        division: BeatDuration::new(1e-9),
    };
    for timing in [free, synced] {
        let frames: Vec<u64> = steps_of(timing, 640, 97).iter().map(|s| s.0).collect();
        let expected: Vec<u64> = (0..10).map(|k| k * MIN_STEP).collect();
        assert_eq!(frames, expected, "{timing:?}");
    }
}

fn arp(settings: ArpSettings) -> Arpeggiator {
    let mut arp = Arpeggiator::new(Group::MIN, 16, 1);
    arp.set_settings(settings);
    arp
}

fn pattern(pattern: Pattern, octaves: u8) -> ArpSettings {
    ArpSettings {
        pattern,
        octaves,
        ..ArpSettings::default()
    }
}

/// The keys struck at frame 0.
fn chord(keys: &[u8]) -> Vec<(u64, Ump)> {
    keys.iter().map(|&k| (0, on(k))).collect()
}

/// The first `count` keys a pattern plays over the chord 60, 64, 67, struck as 67, 60, 64.
fn played(settings: ArpSettings, count: usize) -> Vec<u8> {
    let mut arp = arp(settings);
    // 480 frames a step.
    let out = render(
        &mut arp,
        &Timing::Rate(100.0),
        &chord(&[67, 60, 64]),
        480 * count as u64,
    );
    ons(&out).iter().map(|o| o.1).collect()
}

#[test]
fn each_pattern_orders_a_chord_over_two_octaves() {
    assert_eq!(
        played(pattern(Pattern::Up, 2), 8),
        [60, 64, 67, 72, 76, 79, 60, 64]
    );
    assert_eq!(
        played(pattern(Pattern::Down, 2), 8),
        [79, 76, 72, 67, 64, 60, 79, 76]
    );
    assert_eq!(
        played(pattern(Pattern::UpDown, 2), 12),
        [60, 64, 67, 72, 76, 79, 76, 72, 67, 64, 60, 64]
    );
    assert_eq!(
        played(pattern(Pattern::AsPlayed, 2), 8),
        [67, 60, 64, 79, 72, 76, 67, 60]
    );
}

#[test]
fn random_is_fixed_by_the_seed_and_the_step_and_plays_only_the_set() {
    let run = |seed, block| {
        let mut arp = Arpeggiator::new(Group::MIN, 16, seed);
        arp.set_settings(pattern(Pattern::Random, 2));
        let out = render_in(
            &mut arp,
            &Timing::Rate(100.0),
            &chord(&[60, 64, 67]),
            480 * 200,
            block,
        );
        ons(&out).iter().map(|o| o.1).collect::<Vec<u8>>()
    };
    let first = run(1, 256);
    assert_eq!(first, run(1, 61), "the block size changed the sequence");
    assert_ne!(first, run(2, 256));
    for key in [60, 64, 67, 72, 76, 79] {
        assert!(first.contains(&key), "{key} never played");
    }
    assert!(first.iter().all(|k| [60, 64, 67, 72, 76, 79].contains(k)));
}

#[test]
fn a_note_lasts_the_gates_fraction_of_its_step() {
    let mut arp = arp(ArpSettings {
        gate: Normalized::clamped(0.25),
        ..ArpSettings::default()
    });
    let events = [(100, on(60)), (900, off(60))];
    let out = render(&mut arp, &Timing::Rate(100.0), &events, 2_000);
    // Steps at 100 and 580, a quarter of 480 frames each; no step after the key is up.
    assert_eq!(ons(&out), [(100, 60), (580, 60)]);
    assert_eq!(offs(&out), [(220, 60), (700, 60)]);
}

#[test]
fn a_latched_chord_stays_until_the_next_one() {
    let mut arp = arp(ArpSettings {
        latch: true,
        ..ArpSettings::default()
    });
    let events = [
        (0, on(60)),
        (0, on(64)),
        (100, off(60)),
        (100, off(64)),
        (2_000, on(72)),
        (2_100, off(72)),
    ];
    let out = render(&mut arp, &Timing::Rate(100.0), &events, 3_600);
    let keys: Vec<u8> = ons(&out).iter().map(|o| o.1).collect();
    // The chord goes on with no key down; the key at 2 000 starts a set of its own.
    assert_eq!(keys, [60, 64, 60, 64, 60, 72, 72, 72, 72]);
    assert_eq!(ons(&out)[5].0, 2_000);
    // Off with the latch, nothing is left.
    arp.set_settings(ArpSettings::default());
    let quiet = render(&mut arp, &Timing::Rate(100.0), &[], 2_000);
    assert_eq!(ons(&quiet), []);
}

#[test]
fn the_damper_keeps_a_released_key_in_the_set_and_is_not_sent_on() {
    let mut arp = arp(ArpSettings::default());
    let events = [
        (0, control(64, 127)),
        (0, on(60)),
        (10, off(60)),
        (1_000, control(64, 0)),
    ];
    let out = render(&mut arp, &Timing::Rate(100.0), &events, 3_000);
    assert_eq!(ons(&out), [(0, 60), (480, 60), (960, 60)]);
    assert!(
        out.iter().all(|&(_, p)| note_of(p).is_some()),
        "the pedal went through: {out:?}"
    );
    no_stuck_note(&out);
}

#[test]
fn all_notes_off_and_a_system_reset_empty_the_set() {
    let reset = Ump::from(Message::System(
        Group::MIN,
        system::Message::RealTime(system::RealTime::Reset),
    ));
    for clear in [control(123, 0), control(120, 0), reset] {
        let mut arp = arp(ArpSettings {
            latch: true,
            gate: Normalized::MAX,
            ..ArpSettings::default()
        });
        let events = [(0, on(60)), (700, clear)];
        let out = render(&mut arp, &Timing::Rate(100.0), &events, 3_000);
        assert_eq!(ons(&out), [(0, 60), (480, 60)], "{clear:?}");
        assert_eq!(offs(&out), [(480, 60), (700, 60)], "{clear:?}");
        assert!(out.contains(&(700, clear)), "the message goes through");
        assert!(arp.is_idle(StepTiming::Free {
            rate: Hz::new(100.0),
            sample_rate: RATE
        }));
    }
}

#[test]
fn each_note_keeps_its_keys_channel_velocity_and_protocol_and_the_rest_passes() {
    let mut arp = arp(ArpSettings::default());
    let midi2_on = midi2(tutti_ump::midi2::ChannelVoice::note_on(
        crate::common::note(60),
        tutti_ump::midi2::Velocity::new(0x1234),
    ));
    let bend = control(1, 5);
    let events = [(0, midi2_on), (1, bend)];
    let out = render(&mut arp, &Timing::Rate(100.0), &events, 400);
    assert_eq!(out[0], (0, midi2_on));
    assert_eq!(out[1], (1, bend));
}

#[test]
fn a_synced_arpeggiator_plays_step_k_on_grid_line_k() {
    let mut arp = arp(ArpSettings::default());
    // Playing from beat 2: line 2 is frame 0, and line 2 of the chord is its third note.
    let timing = Timing::beats(
        1.0,
        playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0),
    );
    let out = render(&mut arp, &timing, &chord(&[60, 64, 67]), 72_000);
    assert_eq!(ons(&out), [(0, 67), (24_000, 60), (48_000, 64)]);
}

#[test]
fn a_loop_wrap_goes_on_from_the_new_position_and_leaves_no_note() {
    let mut arp = arp(ArpSettings {
        gate: Normalized::MAX,
        ..ArpSettings::default()
    });
    // A loop of four beats over a chord of three keys.
    let timing = Timing::beats(1.0, looped(rolling(), 0.0, 4.0));
    let mut events = chord(&[60, 64, 67]);
    events.extend([60, 64, 67].map(|k| (150_000, off(k))));
    let out = render(&mut arp, &timing, &events, 200_000);
    assert_eq!(
        ons(&out),
        [
            (0, 60),
            (24_000, 64),
            (48_000, 67),
            (72_000, 60),
            (96_000, 60),
            (120_000, 64),
            (144_000, 67),
        ]
    );
    no_stuck_note(&out);
}

#[test]
fn a_seek_ends_the_note_at_its_frame() {
    let mut machine = Machine::new(rolling());
    // A seek to beat 10.5 at frame 30 000, mid-step.
    machine
        .command(
            Command::Seek {
                to: Beat::new(10.5),
                at: Frame::new(30_000).into(),
            },
            Frame::new(0),
        )
        .unwrap();
    let after = machine.advance(Frame::new(30_000)).unwrap().clone();
    let timing = Timing::Beats(1.0, vec![(0, rolling()), (30_000, after)]);
    let mut arp = arp(ArpSettings {
        gate: Normalized::MAX,
        ..ArpSettings::default()
    });
    let mut events = chord(&[60, 64, 67]);
    events.extend([60, 64, 67].map(|k| (50_000, off(k))));
    let out = render(&mut arp, &timing, &events, 80_000);
    // Beat 11 is half a beat after the seek; line 11 of three notes is the third.
    assert_eq!(ons(&out), [(0, 60), (24_000, 64), (42_000, 67)]);
    assert_eq!(offs(&out)[1], (30_000, 64), "the note ends at the jump");
    no_stuck_note(&out);
}

#[test]
fn a_wrap_inside_a_block_ends_the_note_at_the_wrap() {
    // Lines every 3 beats, a loop of 4: line 1 at beat 3 has a step of 3 beats, which the wrap
    // cuts to the one beat left.
    let transport = looped(rolling(), 0.0, 4.0);
    let timing = Timing::beats(3.0, transport);
    let mut arp = arp(ArpSettings {
        gate: Normalized::MAX,
        ..ArpSettings::default()
    });
    let out = render_in(&mut arp, &timing, &[(0, on(60))], 100_000, 512);
    assert_eq!(ons(&out), [(0, 60), (72_000, 60), (96_000, 60)]);
    assert_eq!(offs(&out), [(72_000, 60), (96_000, 60)]);
}

#[test]
fn a_stop_ends_all_notes_of_the_arpeggiator_and_the_repeat() {
    let stop = |mode| {
        let mut machine = Machine::new(rolling());
        machine
            .command(
                Command::Stop {
                    at: Frame::new(30_000).into(),
                    mode,
                },
                Frame::new(0),
            )
            .unwrap();
        machine.advance(Frame::new(30_000)).unwrap().clone()
    };
    for mode in [StopMode::Stop, StopMode::Pause] {
        let timing = Timing::Beats(1.0, vec![(0, rolling()), (30_000, stop(mode))]);
        let gate = Normalized::MAX;
        let mut arp = arp(ArpSettings {
            gate,
            ..ArpSettings::default()
        });
        let mut repeat = NoteRepeat::new(Group::MIN, 16);
        repeat.set_settings(RepeatSettings { gate });
        let events = chord(&[60, 64, 67]);
        let outs = [
            render(&mut arp, &timing, &events, 100_000),
            render(&mut repeat, &timing, &events, 100_000),
        ];
        for out in outs {
            assert_eq!(ons(&out).last().unwrap().0, 24_000, "a step while stopped");
            assert_eq!(offs(&out).last().unwrap().0, 30_000, "{mode:?}");
            no_stuck_note(&out);
        }
        assert!(arp.is_idle(StepTiming::Synced {
            transport: &stop(mode),
            division: BeatDuration::new(1.0)
        }));
    }
}

#[test]
fn a_repeat_strikes_every_key_that_is_down_at_each_step() {
    let mut repeat = NoteRepeat::new(Group::MIN, 16);
    let events = [(0, on(60)), (500, on(64)), (1_300, off(60))];
    let out = render(&mut repeat, &Timing::Rate(100.0), &events, 2_000);
    assert_eq!(
        ons(&out),
        [
            (0, 60),
            (480, 60),
            (960, 60),
            (960, 64),
            (1_440, 64),
            (1_920, 64)
        ]
    );
    assert_eq!(offs(&out)[0], (240, 60));
    let synced = render(
        &mut NoteRepeat::new(Group::MIN, 16),
        &Timing::beats(0.5, rolling()),
        &[(5, on(60)), (25_000, off(60))],
        50_000,
    );
    assert_eq!(ons(&synced), [(12_000, 60), (24_000, 60)]);
    no_stuck_note(&synced);
}

#[test]
fn a_key_past_the_capacity_takes_the_oldest_and_is_counted() {
    let mut repeat = NoteRepeat::new(Group::MIN, 2);
    let events = chord(&[60, 62, 64]);
    let out = render(&mut repeat, &Timing::Rate(100.0), &events, 100);
    assert_eq!(ons(&out), [(0, 62), (0, 64)]);
    assert_eq!(repeat.counts().refused_notes, Losses::evicted(1));
}

#[test]
fn the_blocks_do_not_change_what_is_played() {
    let events = [
        (7, on(60)),
        (7, on(64)),
        (900, on(67)),
        (20_000, off(60)),
        (50_000, control(123, 0)),
    ];
    let timing = Timing::beats(0.25, looped(rolling(), 0.0, 1.5));
    let run = |block| {
        let mut arp = arp(pattern(Pattern::UpDown, 2));
        render_in(&mut arp, &timing, &events, 60_000, block)
    };
    let one = run(64);
    assert!(one.len() > 8);
    assert_eq!(one, run(512));
    assert_eq!(one, run(1));
}

#[test]
fn a_refused_note_off_is_sent_by_the_next_span() {
    let mut arp = arp(ArpSettings::default());
    let timing = StepTiming::Free {
        rate: Hz::new(1.0),
        sample_rate: RATE,
    };
    let span = Frame::new(0)..Frame::new(64);
    arp.begin(span.clone(), timing, |_, _| true);
    arp.receive(Frame::new(0), on(60), |_, _| true);
    arp.advance(Frame::new(64), timing, |_, _| true);
    // The gate ends at frame 24 000, where the output takes nothing.
    arp.begin(Frame::new(64)..Frame::new(30_000), timing, |_, _| true);
    arp.advance(Frame::new(30_000), timing, |_, _| false);
    assert_eq!(arp.counts().late_note_offs, Losses::late(1));
    assert!(!arp.is_idle(timing));
    let mut out = Vec::new();
    arp.begin(Frame::new(30_000)..Frame::new(30_064), timing, |at, p| {
        out.push((at.get(), p));
        true
    });
    assert_eq!(offs(&out), [(30_000, 60)]);
}

#[test]
fn every_wrap_inside_a_block_ends_the_note_at_the_wrap() {
    // A loop of 750 frames around the line at beat 1/4, a step 375 frames into each lap, and one
    // block of eight laps: more wraps than one listing of a transport's jumps holds.
    let (start, end) = (0.25 - 1.0 / 64.0, 0.25 + 1.0 / 64.0);
    let transport = looped(
        playing(stopped(tempo(120.0), MeterMap::default()), 0, start),
        start,
        end,
    );
    let mut arp = arp(ArpSettings {
        gate: Normalized::MAX,
        ..ArpSettings::default()
    });
    let out = render_in(
        &mut arp,
        &Timing::beats(0.25, transport),
        &[(0, on(60))],
        6_000,
        6_000,
    );
    let steps: Vec<_> = (0..8).map(|lap| (375 + 750 * lap, 60)).collect();
    let wraps: Vec<_> = (1..8).map(|lap| (750 * lap, 60)).collect();
    assert_eq!(ons(&out), steps);
    assert_eq!(offs(&out), wraps);
}

/// Hold 2 is for whatever hold function the instrument has, so it is not taken as a pedal of the
/// keys.
#[test]
fn hold_2_goes_through_and_leaves_the_key_set_alone() {
    let mut arp = arp(ArpSettings::default());
    let events = [(0, control(69, 127)), (0, on(60)), (10, off(60))];
    let out = render(&mut arp, &Timing::Rate(100.0), &events, 3_000);
    assert_eq!(out.first(), Some(&(0, control(69, 127))));
    assert_eq!(ons(&out), [(0, 60)]);
    no_stuck_note(&out);
}

/// MIDI 1.0, Channel Mode Messages: All Notes Off, and each mode message, which does the same,
/// leaves a note that the damper keeps until the pedal comes up. The mode of the keys does not
/// change: both keys struck afterwards are down, and both come up.
#[test]
fn a_key_the_damper_keeps_stays_through_all_notes_off_until_the_pedal_is_up() {
    for number in 123..=127 {
        let mut arp = arp(ArpSettings::default());
        let events = [
            (0, control(64, 127)),
            (0, on(60)),
            (10, off(60)),
            (700, control(number, 0)),
            (1_500, control(64, 0)),
            (2_000, on(64)),
            (2_000, on(67)),
            (2_500, off(64)),
            (2_500, off(67)),
        ];
        let out = render(&mut arp, &Timing::Rate(100.0), &events, 4_000);
        assert_eq!(
            ons(&out),
            [
                (0, 60),
                (480, 60),
                (960, 60),
                (1_440, 60),
                (2_000, 64),
                (2_480, 67)
            ],
            "{number}"
        );
        assert!(out.contains(&(700, control(number, 0))), "{number}");
    }
}

/// No pedal keeps a note from All Sound Off, and the latched chord is not a pedal.
#[test]
fn all_sound_off_and_the_latch_let_go_of_keys_the_damper_keeps() {
    for (latch, number) in [(false, 120), (true, 120), (true, 123)] {
        let mut arp = arp(ArpSettings {
            latch,
            ..ArpSettings::default()
        });
        let events = [
            (0, control(64, 127)),
            (0, on(60)),
            (10, off(60)),
            (700, control(number, 0)),
        ];
        let out = render(&mut arp, &Timing::Rate(100.0), &events, 3_000);
        assert_eq!(ons(&out), [(0, 60), (480, 60)], "{latch} {number}");
        no_stuck_note(&out);
    }
}

/// The Note Ons of `out`, whole, with their frames.
fn struck(out: &[(u64, Ump)]) -> Vec<(u64, Ump)> {
    let on = |&(_, p): &(u64, Ump)| note_of(p).is_some_and(|(on, _)| on);
    out.iter().copied().filter(on).collect()
}

/// M2-104 section 7.4.15: a note with Attribute Pitch 7.9 sounds at that pitch and not at its
/// number's, so an octave moves both. An octave at which either leaves its range has no note.
#[test]
fn a_strike_keeps_its_attribute_and_an_octave_moves_its_pitch() {
    let mut arp = arp(pattern(Pattern::Up, 2));
    let events = [(0, on_at_pitch(60, 61))];
    let out = render(&mut arp, &Timing::Rate(100.0), &events, 1_440);
    assert_eq!(
        struck(&out),
        [
            (0, on_at_pitch(60, 61)),
            (480, on_at_pitch(72, 73)),
            (960, on_at_pitch(60, 61)),
        ]
    );

    for (key, pitch) in [(60, 120), (120, 60)] {
        let mut arp = self::arp(pattern(Pattern::Up, 2));
        let events = [(0, on_at_pitch(key, pitch))];
        let out = render(&mut arp, &Timing::Rate(100.0), &events, 960);
        assert_eq!(
            struck(&out),
            [(0, on_at_pitch(key, pitch)), (480, on_at_pitch(key, pitch))]
        );
    }

    let mut repeat = NoteRepeat::new(Group::MIN, 16);
    let events = [(0, on_at_pitch(60, 61))];
    let out = render(&mut repeat, &Timing::Rate(100.0), &events, 960);
    assert_eq!(
        struck(&out),
        [(0, on_at_pitch(60, 61)), (480, on_at_pitch(60, 61))]
    );
}

/// All Sound Off ends the notes and says nothing of the pedals: the damper that is down keeps a key
/// struck afterwards.
#[test]
fn the_damper_stays_down_through_all_sound_off() {
    let events = [
        (0, control(64, 127)),
        (100, control(120, 0)),
        (700, on(60)),
        (710, off(60)),
        (1_500, control(64, 0)),
    ];
    let mut arp = arp(ArpSettings::default());
    let mut repeat = NoteRepeat::new(Group::MIN, 16);
    for out in [
        render(&mut arp, &Timing::Rate(100.0), &events, 3_000),
        render(&mut repeat, &Timing::Rate(100.0), &events, 3_000),
    ] {
        assert_eq!(ons(&out), [(700, 60), (1_180, 60)]);
        no_stuck_note(&out);
    }
}
