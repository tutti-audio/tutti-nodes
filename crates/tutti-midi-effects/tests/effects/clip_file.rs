//! `ClipTimeline::to_clip`: a clip saved and loaded has the same packets on each side of its
//! bounds, and plays the same notes. A tick is 1/61 440 of a beat.

use std::cmp::Ordering;

use tutti_midi_effects::tutti_midi_file::Clip;
use tutti_midi_effects::tutti_midi_file::clip::{BuildError, Part, Unsupported};
use tutti_midi_effects::{ClipFileError, ClipPlayer, ClipTimeline, MidiClipConfig, MidiClipError};
use tutti_ump::Ump;
use tutti_units::{Beat, BeatDuration};

use crate::clip_player::{clip, play_placed};
use crate::common::{off, on};
use crate::player::*;

const TICK: f64 = 1.0 / 61_440.0;

type Placed = (ClipTimeline, MidiClipConfig);

fn config(content_start: f64, end: f64) -> MidiClipConfig {
    MidiClipConfig::new(Beat::new(1.0))
        .with_content_start(Beat::new(content_start))
        .with_length(Beat::new(end) - Beat::new(content_start))
}

/// The clip saved to bytes and loaded.
fn reloaded((notes, config): &Placed) -> Placed {
    let (file, saved) = notes.to_clip(config).unwrap();
    let file = Clip::from_bytes(&file.to_bytes()).unwrap();
    (ClipTimeline::try_from(&file.timeline()).unwrap(), saved)
}

/// Each packet with where it is to the start of the content and to the clip's end.
fn sides((notes, config): &Placed) -> Vec<(Ump, Ordering, Option<Ordering>)> {
    let to = |a: f64, b: f64| {
        if a < b {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    };
    notes
        .packets()
        .iter()
        .map(|&(beat, packet)| {
            let after = (beat - config.content_start).get();
            let to_end = config.length.map(|length| to(after, length.get()));
            (packet, to(after, 0.0), to_end)
        })
        .collect()
}

/// How much later the content is after a save: whole beats and what the start is rounded by.
fn shift(before: &Placed, after: &Placed) -> f64 {
    (after.1.content_start - before.1.content_start)
        .get()
        .round()
}

fn assert_kept(before: &Placed) {
    let after = reloaded(before);
    assert_eq!(sides(before), sides(&after), "{before:?} {after:?}");
    let later = shift(before, &after);
    for (a, b) in before.0.packets().iter().zip(after.0.packets()) {
        let moved = (b.0 - a.0).get() - later;
        assert!(moved.abs() <= 1.5 * TICK + 1e-9, "{moved} at {:?}", a.0);
    }
    assert_eq!(after.1.start, before.1.start);
    let lengths = [before, &after].map(|placed| placed.1.length.unwrap().get());
    assert!(
        (lengths[0] - lengths[1]).abs() <= TICK + 1e-9,
        "{lengths:?}"
    );
}

#[test]
fn packets_beside_a_bound_stay_on_their_side() {
    // A seventh is 0.14 of a tick past tick 8777, and three are 0.43 past tick 26 331.
    for (start, end) in [
        (1.0 / 7.0, 3.0 / 7.0),
        (0.0, 1.0 / 7.0),
        (1.0 / 9.0, 8.0 / 9.0),
    ] {
        let beside = |bound: f64| [-0.6, -1e-3, 0.0, 1e-3, 0.6].map(|ticks| bound + ticks * TICK);
        let packets: Vec<(f64, Ump)> = (beside(start).into_iter().chain(beside(end)))
            .zip(40..)
            .map(|(beat, key)| (beat, on(key)))
            .collect();
        assert_kept(&(clip(&packets), config(start, end)));
    }
}

#[test]
fn packets_near_the_bounds_of_any_clip_stay_on_their_side() {
    // xorshift64*, from a fixed seed.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1_u64 << 53) as f64
    };
    for _ in 0..2_000 {
        let start = random() * 4.0 - 2.0;
        // From a tenth of a tick to four beats long.
        let end = start + TICK * 10_f64.powf(random() * 6.4 - 1.0);
        let packets: Vec<(f64, Ump)> = (40..60)
            .map(|key| {
                let bound = if random() < 0.5 { start } else { end };
                (bound + (random() * 6.0 - 3.0) * TICK, on(key))
            })
            .collect();
        assert_kept(&(clip(&packets), config(start, end)));
    }
}

#[test]
fn a_loaded_clip_plays_the_notes_it_played() {
    let packets = [
        (-0.25, on(50)),
        (1.0 / 7.0, on(60)),
        (2.0 / 7.0, off(60)),
        (2.0 / 7.0, on(62)),
        (3.0 / 7.0, off(62)),
        (4.0 / 7.0, on(64)),
        (5.0 / 7.0, off(64)),
    ];
    let before = (clip(&packets), config(1.0 / 7.0, 4.0 / 7.0));
    let after = reloaded(&before);
    let [before, after] = [before, after].map(|placed| {
        play_placed(
            &mut ClipPlayer::new(64),
            &placed,
            &[(0, rolling())],
            0,
            72_000,
            64,
        )
    });
    // The clip starts on beat 1, frame 24 000, and a seventh of a beat is 3428.6 frames.
    assert_eq!(ons(&before), [(24_000, 60), (27_429, 62)]);
    assert_eq!(ons(&after), ons(&before));
    assert_eq!(offs(&after), offs(&before));
}

/// A reader of decimal text can be one step of an `f64` off, as `serde_json` is without its
/// `float_roundtrip`.
#[test]
fn a_bound_read_back_one_step_off_plays_the_same_notes() {
    let seventh = |n: f64| (n / 7.0 * 61_440.0).round() / 61_440.0;
    let [first, end] = [seventh(27.0), seventh(29.0)];
    let notes = clip(&[
        (seventh(26.0), on(59)),
        (first, on(60)),
        (seventh(28.0), off(60)),
        (end, on(61)),
    ]);
    let placed = config(first, end);
    let length = placed.length.unwrap().get();
    for start in [first.next_down(), first, first.next_up()] {
        for length in [length.next_down(), length, length.next_up()] {
            let read = placed
                .with_content_start(Beat::new(start))
                .with_length(BeatDuration::new(length));
            let read = (notes.clone(), read);
            for placed in [&read, &reloaded(&read)] {
                let mut player = ClipPlayer::new(64);
                let out = play_placed(&mut player, placed, &[(0, rolling())], 0, 72_000, 64);
                assert_eq!(ons(&out), [(24_000, 60)], "{placed:?}");
            }
        }
    }
}

#[test]
fn notes_before_beat_0_move_later_with_the_start() {
    let packets = [(-2.5, on(60)), (-2.0, off(60)), (1.0, on(62))];
    let (notes, saved) = reloaded(&(clip(&packets), config(-2.0, 2.0)));
    let beats: Vec<f64> = notes.packets().iter().map(|e| e.0.get()).collect();
    assert_eq!(beats, [0.5, 1.0, 4.0]);
    assert_eq!(saved, config(1.0, 5.0));
}

#[test]
fn a_note_a_hair_before_a_start_at_beat_0_gets_a_tick_of_its_own() {
    let start = 0.3 * TICK;
    let before = (clip(&[(0.0, on(60)), (start, on(62))]), config(start, 1.0));
    let (notes, saved) = reloaded(&before);
    assert_eq!(saved.content_start, Beat::new(1.0));
    assert!(notes.packets()[0].0 < saved.content_start);
    assert_eq!(notes.packets()[1].0, saved.content_start);
}

#[test]
fn beats_on_ticks_are_saved_as_they_are() {
    let beats = [
        0.0,
        1.0 / 4096.0,
        0.2,
        1.0 / 3.0,
        0.5,
        2.0 / 3.0,
        7.0 / 5.0,
        1000.25,
    ];
    let packets: Vec<(f64, Ump)> = beats
        .into_iter()
        .zip(40..)
        .map(|(b, k)| (b, on(k)))
        .collect();
    let mut placed = (clip(&packets), config(1.0 / 3.0, 8.0));
    placed.1.length = Some(BeatDuration::new(4.0));
    let (notes, saved) = reloaded(&placed);
    assert_eq!(notes, placed.0);
    assert_eq!(saved.content_start, placed.1.content_start);
    assert!((saved.length.unwrap().get() - 4.0).abs() < 1e-12);
}

#[test]
fn a_bound_no_packet_can_reach_stays_as_it_is() {
    let notes = clip(&[(0.0, on(60)), (1.0, off(60))]);
    for config in [
        MidiClipConfig::new(Beat::ZERO),
        config(-3.0 / 7.0, 1e300),
        MidiClipConfig::new(Beat::ZERO).with_content_start(Beat::new(1e300)),
    ] {
        assert_eq!(notes.to_clip(&config).unwrap().1, config);
    }
}

#[test]
fn what_a_file_cannot_have_is_refused_by_name() {
    let at_0 = MidiClipConfig::new(Beat::ZERO);
    let refused = |packets: &[(f64, Ump)]| clip(packets).to_clip(&at_0).unwrap_err();
    assert_eq!(
        refused(&[(1e300, on(60))]),
        ClipFileError::File(BuildError::TooLarge)
    );
    // A JR Clock, a Utility message.
    assert_eq!(
        refused(&[(0.0, Ump::masked([0x0010_0000, 0, 0, 0]))]),
        ClipFileError::File(BuildError::Unsupported {
            part: Part::SequenceData,
            message: Unsupported::Utility,
        })
    );
    let length = BeatDuration::new(0.0);
    assert_eq!(
        ClipTimeline::default()
            .to_clip(&at_0.with_length(length))
            .unwrap_err(),
        ClipFileError::Config(MidiClipError::Length { length })
    );
}
