//! The pages a feeder keeps for the places a transport can jump to.

use crate::clip_test_setup::*;
use crate::drive::{Built, ClipValue, streamed_clip};
use crate::not_loaded::*;
use crate::streamed::*;
use arc_lend::Publisher;
use tutti_buffers::ChannelMap;
use tutti_nodes_clip::tutti_stream::MemorySource;
use tutti_nodes_clip::{ClipError, StreamCapacity};
use tutti_stream::FillProgress;
use tutti_timeline::{At, Command, Machine, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Frame, Seconds};

/// A transport that has played since frame `since` on `beat` in a loop back to beat 0 from
/// frame 72 000 of the song, which is mid-page.
fn armed(since: usize, beat: f64) -> Transport {
    looped(playing(since, beat), 0.0, 3.0)
}

/// Pages of 1024 frames, a lookahead of 50 ms and a margin of 100 ms.
fn pinning(margin: f64) -> StreamCapacity {
    StreamCapacity {
        margin: Seconds::new(margin),
        ..short_sighted()
    }
}

/// Stops filling well before the wrap, with the end of the loop loaded and its start far out of
/// the lookahead's reach, and renders over the wrap. Returns the frames left silent.
fn over_the_wrap(margin: f64) -> (u64, Vec<f32>) {
    let source = MemorySource::new(ramps(LONG, 1));
    let start = armed(0, 2.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(margin), start);
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    // The wrap is on output frame 24 000, and source frame 72 000 is in the page to 72 704.
    run(&mut out, &mut streamed, 21_184, true);
    run(&mut out, &mut streamed, 28_800, false);
    (
        streamed.handle.readings.missing.get().lost,
        out.out.swap_remove(0),
    )
}

/// The start of an armed loop is kept loaded, so a wrap onto it misses nothing though the feeder
/// did not run near it, for the margin and longer.
#[test]
fn a_wrap_onto_a_loop_start_far_behind_misses_nothing() {
    let (missing, out) = over_the_wrap(0.1);
    assert_eq!(missing, 0);
    on_time(&out, 24_064..28_800, 24_000);
    // With a margin of nothing, only the page the start is in is kept.
    let (missing, _) = over_the_wrap(0.0);
    assert!(missing > 3_000, "{missing}");
}

/// Many wraps, filling all along, miss nothing.
#[test]
fn every_wrap_misses_nothing() {
    let source = MemorySource::new(ramps(LONG, 1));
    let start = looped(playing(0, 0.0), 0.0, 1.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), start);
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 240_000, true);
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
    assert_eq!(streamed.handle.places_refused(), 0);
}

/// A queued seek's target is kept from the moment it is published, however far off its frame.
#[test]
fn a_queued_jump_is_kept_before_it_is_near() {
    let mut machine = Machine::new(playing(0, 0.0));
    let at = Frame::new(48_000);
    let seek = Command::Seek {
        to: Beat::new(4.0),
        at: At::Frame(at),
    };
    let queued = machine
        .command(seek, Frame::ZERO)
        .unwrap()
        .transport
        .unwrap()
        .clone();
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), queued);
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(streamed.handle.places_refused(), 0);
    // Up to the frame with no more filling: the target's pages are in, though the way there is
    // not.
    run(&mut out, &mut streamed, 48_000, false);
    let missed = streamed.handle.readings.missing.get().lost;
    let applied = machine.advance(at).unwrap().clone();
    streamed.transport.publish(applied);
    run(&mut out, &mut streamed, 52_800, false);
    on_time(
        &out.out[0],
        48_064..52_800,
        48_000_usize.wrapping_sub(96_000),
    );
    // The seek's fade has no old side to fade out, as the way there was missing.
    assert_eq!(streamed.handle.readings.missing.get().lost, missed + 64);
    assert_eq!(streamed.handle.places_refused(), 0);
}

/// A clip that would start on the frame of a queued seek is composed ahead there before the seek
/// applies, over pages nothing reads: the seek drops those frames, and they are not missing.
#[test]
fn frames_composed_past_a_queued_seek_are_not_missing() {
    let mut machine = Machine::new(playing(0, 0.0));
    let at = Frame::new(48_000);
    let seek = Command::Seek {
        to: Beat::new(8.0),
        at: At::Frame(at),
    };
    let queued = machine
        .command(seek, Frame::ZERO)
        .unwrap()
        .transport
        .unwrap()
        .clone();
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), queued);
    // It starts on beat 2, which is the seek's frame, and lasts a beat.
    let value = ClipValue::streamed(
        tutti_dsp_sample::SampleLayout::new(tutti_units::Samples::new(LONG)).unwrap(),
        Beat::new(2.0),
    )
    .with_length(tutti_units::BeatDuration::new(1.0));
    streamed.handle.set(value).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 48_000, true);
    let applied = machine.advance(at).unwrap().clone();
    streamed.transport.publish(applied);
    run(&mut out, &mut streamed, 52_800, true);
    assert!(out.out[0].iter().all(|&x| x == 0.0));
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}

/// A target's pages go when it does, and a clip that sounds at none and is far from the playhead
/// holds no buffers.
#[test]
fn a_moved_loop_releases_its_pages() {
    let source = MemorySource::new(ramps(LONG, 1));
    let start = looped(stopped(0.0), 4.0, 6.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), start);
    // The clip starts on beat 8, past where the lookahead reads and where the loop is.
    let value = ClipValue::streamed(
        tutti_dsp_sample::SampleLayout::new(tutti_units::Samples::new(LONG)).unwrap(),
        Beat::new(8.0),
    );
    streamed.handle.set(value).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    let play = |out: &mut Rendering, streamed: &mut Streaming| {
        for _ in 0..64 {
            load(&mut streamed.feeder);
            out.block(64);
        }
    };
    play(&mut out, &mut streamed);
    assert_eq!(streamed.feeder.buffers(), 0);
    streamed.command(out.frame(), loop_of(Some((9.0, 10.0))));
    play(&mut out, &mut streamed);
    // 4 992 frames from frame 24 000 of the source: pages 23 to 28.
    assert_eq!(streamed.feeder.buffers(), 6);
    streamed.command(out.frame(), loop_of(None));
    streamed.stop_on(out.frame(), 0.0);
    play(&mut out, &mut streamed);
    assert_eq!(streamed.feeder.buffers(), 0);
}

/// A target whose margin reads more places than there are slots for is refused and counted, and
/// the read-ahead keeps its slots.
#[test]
fn a_target_that_does_not_fit_is_refused_and_the_rest_plays() {
    let source = MemorySource::new(ramps(LONG, 1));
    let start = looped(playing(0, 1.0), 0.0, 4.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), start);
    // Sixty places of the source in the loop start's margin, far apart.
    let segments: Vec<_> = (0..60)
        .map(|n| scattered(n, 0.0015, |n| 0.05 + n as f64 * 0.05))
        .chain([scattered(60, 0.0015, |_| 0.5)])
        .collect();
    let map = TimeMap::new(segments).unwrap();
    streamed.handle.set(whole(LONG).with_map(map)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(streamed.handle.places_refused(), 1);
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}

/// Segment `n` of a map whose segments last `lasts` seconds, each from its own place of the source.
fn scattered(n: usize, lasts: f64, source: impl Fn(usize) -> f64) -> Segment<Seconds> {
    Segment {
        start: Seconds::new(n as f64 * lasts),
        source: Seconds::new(source(n)),
        slope: SecondsPerSecond::new(1.0).unwrap(),
    }
}

/// A margin is finite and zero or longer.
#[test]
fn a_margin_is_checked() {
    for margin in [f64::NAN, f64::INFINITY, -1.0] {
        let transport = Publisher::new(playing(0, 0.0));
        let refused = streamed_clip(
            ChannelMap::MONO,
            &transport,
            MemorySource::new(ramps(4_000, 1)),
            pinning(margin),
            Built::Direct,
        )
        .err();
        assert!(
            matches!(refused, Some(ClipError::Margin { .. })),
            "{margin}: {refused:?}"
        );
    }
}

/// [`pinning`] with room for `cues` cues.
fn cueing(cues: usize) -> StreamCapacity {
    StreamCapacity {
        cues,
        ..pinning(0.05)
    }
}

/// Plays a clip from its start with cues on beats 4 and 6, fills `fills` times, then jumps to
/// `beat` and renders with no more filling. Returns the frames left silent.
fn jump_to(cues: usize, fills: Option<usize>, beat: f64) -> u64 {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(cues), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let beats = [Beat::new(4.0), Beat::new(6.0)];
    streamed.handle.set_cues(&beats[..cues]).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    match fills {
        Some(fills) => {
            for _ in 0..fills {
                streamed.feeder.fill().unwrap();
            }
        }
        None => {
            load(&mut streamed.feeder);
            let answer = streamed.feeder.fill().unwrap();
            assert!(matches!(answer, FillProgress::Complete), "{answer:?}");
        }
    }
    run(&mut out, &mut streamed, 1_024, false);
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
    streamed.roll_at(1_024, beat);
    run(&mut out, &mut streamed, 3_072, false);
    streamed.handle.readings.missing.get().lost
}

/// A jump to a cue far from the playhead misses nothing, where without the cue it does.
#[test]
fn a_jump_to_a_cue_misses_nothing() {
    assert_eq!(jump_to(2, None, 4.0), 0);
    assert_eq!(jump_to(2, None, 6.0), 0);
    assert!(jump_to(0, None, 4.0) > 1_000);
}

/// The cues of a config are read as those of `set_cues` are, which sets the same.
#[test]
fn the_cues_of_a_config_are_kept_loaded() {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(1), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let controls = &streamed.handle.controls;
    let config = controls.config().with_cues([Beat::new(4.0)]);
    controls.set(config).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    run(&mut out, &mut streamed, 1_024, false);
    streamed.roll_at(1_024, 4.0);
    run(&mut out, &mut streamed, 3_072, false);
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}

/// Pages are read for what is about to sound first, then for the targets in the order they are
/// listed: three pages for the playhead, then four for the first cue.
#[test]
fn what_is_about_to_sound_is_read_before_the_targets_in_order() {
    assert_eq!(jump_to(2, Some(7), 4.0), 0);
    assert!(jump_to(2, Some(7), 6.0) > 1_000);
    assert!(jump_to(2, Some(3), 4.0) > 1_000);
}

/// A cue where the clip does not sound holds nothing, and is not refused.
#[test]
fn a_cue_where_the_clip_is_silent_holds_nothing() {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(1), stopped(-8.0));
    streamed.handle.set(whole(LONG)).unwrap();
    streamed.handle.set_cues(&[Beat::new(-4.0)]).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    for _ in 0..64 {
        load(&mut streamed.feeder);
        out.block(64);
    }
    assert_eq!(streamed.feeder.buffers(), 0);
    assert_eq!(streamed.handle.places_refused(), 0);
}

/// The pages of a list's cues go with it.
#[test]
fn a_new_list_of_cues_releases_the_old_ones_pages() {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(1), stopped(-8.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    let mut play = |streamed: &mut Streaming| {
        for _ in 0..64 {
            load(&mut streamed.feeder);
            out.block(64);
        }
        streamed.feeder.buffers()
    };
    assert_eq!(play(&mut streamed), 0);
    streamed.handle.set_cues(&[Beat::new(4.0)]).unwrap();
    // 2 592 frames from source frame 96 000, mid-page: pages 93 to 96.
    assert_eq!(play(&mut streamed), 4);
    streamed.handle.set_cues(&[]).unwrap();
    assert_eq!(play(&mut streamed), 0);
}

/// A list too long for the capacity, or with a beat that is not finite, is refused by name, and
/// the list set before stays. A clip has room for no cues unless its capacity says so.
#[test]
fn a_list_of_cues_is_checked() {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(1), stopped(-8.0));
    streamed.handle.set(whole(LONG)).unwrap();
    streamed.handle.set_cues(&[Beat::new(4.0)]).unwrap();
    let refused = streamed.handle.set_cues(&[Beat::new(1.0), Beat::new(2.0)]);
    assert!(
        matches!(refused, Err(ClipError::Cues { cues: 2, most: 1 })),
        "{refused:?}"
    );
    for beat in [f64::NAN, f64::INFINITY] {
        let refused = streamed.handle.set_cues(&[Beat::new(beat)]);
        assert!(
            matches!(refused, Err(ClipError::Cue { place: 0 })),
            "{refused:?}"
        );
    }
    let mut out = Rendering::over(&mut streamed.node);
    for _ in 0..64 {
        load(&mut streamed.feeder);
        out.block(64);
    }
    // The cue on beat 4 is still kept: pages 93 to 96.
    assert_eq!(streamed.feeder.buffers(), 4);
    assert_eq!(StreamCapacity::default().cues, 0);
}

/// Every cue the capacity has room for has slots for its margin.
#[test]
fn each_cue_has_room_for_its_margin() {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(6), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let beats: [Beat; 6] = std::array::from_fn(|n| Beat::new(1.0 + n as f64));
    streamed.handle.set_cues(&beats).unwrap();
    let _out = Rendering::over(&mut streamed.node);
    load(&mut streamed.feeder);
    assert_eq!(streamed.handle.places_refused(), 0);
    // Four or five pages a cue, besides what is about to sound.
    assert!(
        streamed.feeder.buffers() >= 6 * 4,
        "{}",
        streamed.feeder.buffers()
    );
}

/// The page buffers [`StreamCapacity`] states for a default clip of a stereo source: what is about
/// to sound takes at most 15, each target at most 8, and however seeks outrun loading, no more
/// than 45 without cues.
#[test]
fn a_default_clip_has_the_buffers_its_capacity_states() {
    let buffers = |transport: Transport, cues: usize| {
        let source = MemorySource::new(ramps(2_000_000, 2));
        let capacity = StreamCapacity {
            cues,
            ..StreamCapacity::default()
        };
        let mut streamed = streaming_with(ChannelMap::STEREO, source, capacity, transport.clone());
        // At twice the source's speed, the fastest.
        let map = TimeMap::<Seconds>::new(vec![Segment {
            start: Seconds::new(0.0),
            source: Seconds::new(0.0),
            slope: SecondsPerSecond::new(2.0).unwrap(),
        }])
        .unwrap();
        streamed.handle.set(whole(2_000_000).with_map(map)).unwrap();
        let beats: Vec<_> = (0..cues)
            .map(|n| Beat::new(16.0 + 8.0 * n as f64))
            .collect();
        streamed.handle.set_cues(&beats).unwrap();
        let mut out = Rendering::over(&mut streamed.node);
        let mut most = 0;
        // Seeks that outrun the loading, then none.
        for n in 0..24 {
            streamed.roll_at(out.frame(), 0.73 + f64::from(n % 12) * 1.7);
            for _ in 0..10 {
                streamed.feeder.fill().unwrap();
                most = most.max(streamed.feeder.buffers());
            }
            out.block(64);
        }
        streamed.roll_at(out.frame(), 1.1);
        // A block for every two pages, where every buffer is out.
        for _ in 0..64 {
            load(&mut streamed.feeder);
            out.block(64);
        }
        let answer = streamed.feeder.fill().unwrap();
        assert!(matches!(answer, FillProgress::Complete), "{answer:?}");
        (streamed.feeder.buffers(), most)
    };
    let alone = buffers(playing(0, 0.0), 0);
    assert!((13..=15).contains(&alone.0), "{alone:?}");
    let armed = buffers(looped(playing(0, 0.0), 40.0, 56.0), 0);
    assert!((alone.0 + 6..=alone.0 + 8).contains(&armed.0), "{armed:?}");
    assert!(armed.1 <= 45, "{armed:?}");
    let cued = buffers(playing(0, 0.0), 2);
    assert!((alone.0 + 12..=alone.0 + 16).contains(&cued.0), "{cued:?}");
    assert!(cued.1 <= 61, "{cued:?}");
}
