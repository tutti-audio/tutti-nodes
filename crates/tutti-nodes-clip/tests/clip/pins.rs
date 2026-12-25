//! The pages a feeder keeps for the places a transport can jump to.

use crate::rig::*;
use crate::starved::*;
use crate::streamed::*;
use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    ClipError, Cover, Filled, Pin, Publisher, StreamCapacity, StreamedClip, Target,
};
use tutti_timeline::{
    At, Command, Machine, Playback, SecondsPerSecond, Segment, TimeMap, Transport,
};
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
    (streamed.handle.missing().lost, out.out.swap_remove(0))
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
    assert_eq!(streamed.handle.missing().lost, 0);
    assert_eq!(streamed.feeder.targets(), [(Target::LoopStart, Pin::Kept)]);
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
    let queued = machine.command(seek, Frame::ZERO).unwrap().unwrap().clone();
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), queued);
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(streamed.feeder.targets(), [(Target::Jump, Pin::Kept)]);
    // Up to the frame with no more filling: the target's pages are in, though the way there is
    // not.
    run(&mut out, &mut streamed, 48_000, false);
    let missed = streamed.handle.missing().lost;
    let applied = machine.advance(at).unwrap().clone();
    streamed.transport.publish(applied);
    run(&mut out, &mut streamed, 52_800, false);
    on_time(
        &out.out[0],
        48_064..52_800,
        48_000_usize.wrapping_sub(96_000),
    );
    assert_eq!(streamed.handle.missing().lost, missed);
    assert_eq!(streamed.feeder.targets(), [(Target::Jump, Pin::Kept)]);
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
    let queued = machine.command(seek, Frame::ZERO).unwrap().unwrap().clone();
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), queued);
    // It starts on beat 2, which is the seek's frame, and lasts a beat.
    let value = tutti_nodes_clip::ClipValue::streamed(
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
    assert_eq!(streamed.handle.missing().lost, 0);
}

/// A target's pages go when it does, and a clip that sounds at none and is far from the playhead
/// holds no buffers.
#[test]
fn a_moved_loop_releases_its_pages() {
    let source = MemorySource::new(ramps(LONG, 1));
    let start = looped(stopped(0.0), 4.0, 6.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, pinning(0.1), start);
    // The clip starts on beat 8, past where the lookahead reads and where the loop is.
    let value = tutti_nodes_clip::ClipValue::streamed(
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
    assert_eq!(
        streamed.feeder.targets(),
        [(Target::LoopStart, Pin::Silent)]
    );
    assert_eq!(streamed.feeder.buffers(), 0);
    streamed.transport.publish(looped(stopped(0.0), 9.0, 10.0));
    play(&mut out, &mut streamed);
    assert_eq!(streamed.feeder.targets(), [(Target::LoopStart, Pin::Kept)]);
    // 4 992 frames from frame 24 000 of the source: pages 23 to 28.
    assert_eq!(streamed.feeder.buffers(), 6);
    streamed.transport.publish(stopped(0.0));
    play(&mut out, &mut streamed);
    assert_eq!(streamed.feeder.targets(), []);
    assert_eq!(streamed.feeder.buffers(), 0);
}

/// A target whose margin reads more places than there are slots for is refused by name, and the
/// read-ahead keeps its slots.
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
    let targets = streamed.feeder.targets();
    assert!(
        matches!(targets, [(Target::LoopStart, Pin::Refused(_))]),
        "{targets:?}"
    );
    assert_eq!(streamed.handle.missing().lost, 0);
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
        let refused = StreamedClip::<f32>::new(
            &RenderConfig::default(),
            ChannelMap::MONO,
            &transport,
            MemorySource::new(ramps(4_000, 1)),
            pinning(margin),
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
    let cued = streamed.handle.set_cues(&beats[..cues]).unwrap();
    match fills {
        Some(fills) => {
            for _ in 0..fills {
                streamed.feeder.fill().unwrap();
            }
        }
        None => {
            load(&mut streamed.feeder);
            let answer = streamed.feeder.fill().unwrap();
            assert!(
                matches!(answer, Filled::Ready { cues_sent, .. } if cues_sent == cued),
                "{answer:?}"
            );
        }
    }
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 1_024, false);
    assert_eq!(streamed.handle.missing().lost, 0);
    let covered = streamed.feeder.covers(Beat::new(beat));
    streamed.transport.publish(playing(1_024, beat));
    run(&mut out, &mut streamed, 3_072, false);
    let missed = streamed.handle.missing().lost;
    // What `covers` said before the jump is what the jump then found.
    let found = if missed == 0 { Cover::Hit } else { Cover::Miss };
    assert_eq!(covered, found, "{missed} frames missed");
    missed
}

/// A jump to a cue far from the playhead misses nothing, where without the cue it does.
#[test]
fn a_jump_to_a_cue_misses_nothing() {
    assert_eq!(jump_to(2, None, 4.0), 0);
    assert_eq!(jump_to(2, None, 6.0), 0);
    assert!(jump_to(0, None, 4.0) > 1_000);
}

/// Pages are read for what is about to sound first, then for the targets in the order they are
/// listed: three pages for the playhead, then four for the first cue.
#[test]
fn what_is_about_to_sound_is_read_before_the_targets_in_order() {
    assert_eq!(jump_to(2, Some(7), 4.0), 0);
    assert!(jump_to(2, Some(7), 6.0) > 1_000);
    assert!(jump_to(2, Some(3), 4.0) > 1_000);
}

/// The targets are the loop's start and then the cues, each by its place in the list and the
/// generation of that list, and a cue where the clip does not sound is silent.
#[test]
fn a_cue_is_reported_by_its_list_and_place() {
    let source = MemorySource::new(ramps(LONG, 1));
    let start = looped(playing(0, 0.0), 0.0, 1.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(2), start);
    streamed.handle.set(whole(LONG)).unwrap();
    load(&mut streamed.feeder);
    let of = streamed
        .handle
        .set_cues(&[Beat::new(4.0), Beat::new(-8.0)])
        .unwrap();
    load(&mut streamed.feeder);
    assert_eq!(
        streamed.feeder.targets(),
        [
            (Target::LoopStart, Pin::Kept),
            (Target::Cue { of, place: 0 }, Pin::Kept),
            (Target::Cue { of, place: 1 }, Pin::Silent),
        ]
    );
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
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(1), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let of = streamed.handle.set_cues(&[Beat::new(4.0)]).unwrap();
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
    load(&mut streamed.feeder);
    assert_eq!(
        streamed.feeder.targets(),
        [(Target::Cue { of, place: 0 }, Pin::Kept)]
    );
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
    load(&mut streamed.feeder);
    let targets = streamed.feeder.targets();
    assert!(
        targets.len() == 6 && targets.iter().all(|(_, pin)| *pin == Pin::Kept),
        "{targets:?}"
    );
}

/// `transport`, playing from `beat` since frame `since`.
fn playing_on(transport: &Transport, since: u64, beat: f64) -> Transport {
    let playback = Playback::Playing {
        since: Frame::new(since),
        from: Beat::new(beat),
    };
    transport.clone().with_playback(playback).unwrap()
}

/// The page buffers [`StreamCapacity`] states for a default clip of a stereo source: what is about
/// to sound takes at most 15, each target at most 8, and however seeks outrun loading, no more
/// than 31 without cues.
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
            streamed
                .transport
                .publish(playing_on(&transport, 0, 0.73 + f64::from(n % 12) * 1.7));
            for _ in 0..10 {
                streamed.feeder.fill().unwrap();
                most = most.max(streamed.feeder.buffers());
            }
            out.block(64);
        }
        streamed.transport.publish(playing_on(&transport, 0, 1.1));
        // A block for every two pages, where every buffer is out.
        for _ in 0..64 {
            load(&mut streamed.feeder);
            out.block(64);
        }
        let answer = streamed.feeder.fill().unwrap();
        assert!(matches!(answer, Filled::Ready { .. }), "{answer:?}");
        (streamed.feeder.buffers(), most)
    };
    let alone = buffers(playing(0, 0.0), 0);
    assert!((13..=15).contains(&alone.0), "{alone:?}");
    let armed = buffers(looped(playing(0, 0.0), 40.0, 56.0), 0);
    assert!((alone.0 + 6..=alone.0 + 8).contains(&armed.0), "{armed:?}");
    assert!(armed.1 <= 31, "{armed:?}");
    let cued = buffers(playing(0, 0.0), 2);
    assert!((alone.0 + 12..=alone.0 + 16).contains(&cued.0), "{cued:?}");
    assert!(cued.1 <= 47, "{cued:?}");
}

/// `covers` reads what has been sent: a place not loaded is a miss, a kept target and what is about
/// to sound are hits, and a place where the clip does not sound is neither.
#[test]
fn covers_answers_from_what_has_been_sent() {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(1), playing(0, 0.0));
    let covers = |streamed: &Streaming, beat: f64| streamed.feeder.covers(Beat::new(beat));
    // No value, so nothing sounds anywhere.
    assert_eq!(covers(&streamed, 4.0), Cover::Silent);
    streamed.handle.set(whole(LONG)).unwrap();
    streamed.handle.set_cues(&[Beat::new(4.0)]).unwrap();
    assert_eq!(covers(&streamed, 0.0), Cover::Miss);
    assert_eq!(covers(&streamed, 4.0), Cover::Miss);
    load(&mut streamed.feeder);
    assert_eq!(covers(&streamed, 0.0), Cover::Hit);
    assert_eq!(covers(&streamed, 4.0), Cover::Hit);
    assert_eq!(covers(&streamed, 6.0), Cover::Miss);
    assert_eq!(covers(&streamed, -8.0), Cover::Silent);
    assert_eq!(covers(&streamed, f64::NAN), Cover::Silent);
}

/// A place whose margin reads more than one stretch of the source is a hit only with all of them
/// sent: across the wrap of a loop, the loop's start is kept and the end before it is not loaded.
#[test]
fn covers_needs_every_stretch_the_margin_reads() {
    let source = MemorySource::new(ramps(LONG, 1));
    let at = looped(playing(0, 0.0), 4.0, 8.0);
    let mut streamed = streaming_with(ChannelMap::MONO, source, cueing(0), at);
    streamed.handle.set(whole(LONG)).unwrap();
    load(&mut streamed.feeder);
    let covers = |beat: f64| streamed.feeder.covers(Beat::new(beat));
    assert_eq!(covers(4.0), Cover::Hit);
    // 480 frames before the wrap, well within the margin.
    assert_eq!(covers(7.98), Cover::Miss);
}
