//! A value that is checked first and set later.

use crate::clip_test_setup::*;
use crate::drive::{Built, ClipValue, Streamed, StreamedClipHandle, streamed_clip};
use arc_lend::Publisher;
use tutti_buffers::ChannelMap;
use tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{ClipAudio, ClipError, StreamCapacity};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap};
use tutti_units::{Beat, Samples, Seconds};

/// A handle for a source of `frames` frames, read at up to `max_speed`.
fn streamed(frames: usize, max_speed: f64) -> StreamedClipHandle {
    let capacity = StreamCapacity {
        max_speed: ReadRate::new(max_speed).unwrap(),
        ..StreamCapacity::default()
    };
    let (_node, handle, _feeder) = streamed_clip(
        ChannelMap::MONO,
        Publisher::new(stopped(0.0)),
        MemorySource::new(ramps(frames, 1)),
        capacity,
        Built::Direct,
    )
    .unwrap();
    handle
}

/// A value over a source of `frames` frames, read at `speed`.
fn at_speed(frames: usize, speed: f64) -> ClipValue<Streamed> {
    let layout = SampleLayout::new(Samples::new(frames)).unwrap();
    let map = TimeMap::<Seconds>::new([Segment {
        start: Seconds::ZERO,
        source: Seconds::ZERO,
        slope: SecondsPerSecond::new(speed).unwrap(),
    }]);
    ClipValue::streamed(layout, Beat::ZERO).with_map(map.unwrap())
}

#[test]
fn a_check_changes_nothing_until_it_is_set() {
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), ramp_clip(0.0));
    let applied = setup.handle.running().generation;
    setup.block(512);
    let playing_since = setup.handle.running().generation;
    assert_ne!(playing_since, applied);

    // One beat later, so silent now.
    let later = setup.handle.check(ramp_clip(1.0)).unwrap();
    setup.block(512);
    check(&setup.out[0], 0..1_024, |n| ramp(n, 0));
    assert_eq!(setup.handle.running().generation, playing_since);

    let set = setup.handle.set_checked(later);
    setup.block(512);
    assert_eq!(setup.handle.running().generation, set);
    check(&setup.out[0], 1_024..1_536, |n| tail(ramp(n, 0), n - 1_024));
}

#[test]
fn a_check_refuses_what_set_refuses() {
    let setup = ClipTestSetup::mono(playing(0, 0.0), ramp_clip(0.0));
    let stereo = clip(ClipAudio::Float(ramps(100, 2)), 0.0);
    let refused = setup.handle.check(stereo).unwrap_err();
    assert!(matches!(refused, ClipError::NeedsNewNode), "{refused}");

    let handle = streamed(1_000, 2.0);
    let refused = handle.check(at_speed(1_000, 3.0)).unwrap_err();
    assert!(matches!(refused, ClipError::Capacity { .. }), "{refused}");
    // It says what to do about it, in the program's words.
    assert_eq!(
        refused.to_string(),
        "a speed of 3 is above the 2 the streamed clip has room for; build a new clip from a \
         sound with a higher StreamCapacity::max_speed"
    );
}

#[test]
fn maps_with_the_same_segments_are_equal() {
    let map = |speed| at_speed(100, speed).map;
    assert_eq!(map(1.0), map(1.0));
    assert_ne!(map(1.0), map(2.0));
    assert_ne!(map(1.0), Some(beat_map(1.0).into()));
}
