//! A value that is checked first and set later.

use crate::rig::*;
use arc_lend::Publisher;
use tutti_buffers::{AudioBuf, ChannelMap};
use tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_graph_node::RenderConfig;
use tutti_music::MeterMap;
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    Clip, ClipAudio, ClipError, ClipValue, StreamCapacity, StreamedClip, StreamedClipHandle,
};
use tutti_tempo::TempoMap;
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Bpm, SampleRate, Samples, Seconds};

/// A handle for a source of `frames` frames, read at up to `max_speed`.
fn streamed(frames: usize, max_speed: f64) -> StreamedClipHandle<f32> {
    let capacity = StreamCapacity {
        max_speed: ReadRate::new(max_speed).unwrap(),
        ..StreamCapacity::default()
    };
    let (_node, handle, _feeder) = StreamedClip::new(
        &RenderConfig::default(),
        ChannelMap::MONO,
        Publisher::new(stopped(0.0)),
        MemorySource::new(ramps(frames, 1)),
        capacity,
    )
    .unwrap();
    handle
}

/// A value over a source of `frames` frames, read at `speed`.
fn at_speed(frames: usize, speed: f64) -> ClipValue<f32, tutti_nodes_clip::Streamed> {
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
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0));
    let applied = rig.handle.applied();
    rig.block(512);
    let playing_since = rig.handle.applied();
    assert_ne!(playing_since, applied);

    // One beat later, so silent now.
    let later = rig.handle.check(ramp_clip(1.0)).unwrap();
    rig.block(512);
    check(&rig.out[0], 0..1_024, |n| ramp(n, 0));
    assert_eq!(rig.handle.applied(), playing_since);

    let set = rig.handle.set_checked(later);
    rig.block(512);
    assert_eq!(rig.handle.applied(), set);
    check(&rig.out[0], 1_024..1_536, |n| tail(ramp(n, 0), n - 1_024));
}

#[test]
fn a_check_refuses_what_set_refuses() {
    let rig = Rig::mono(playing(0, 0.0), ramp_clip(0.0));
    let stereo = clip(ClipAudio::Float(ramps(100, 2)), 0.0);
    let refused = rig.handle.check(stereo).unwrap_err();
    assert!(matches!(refused, ClipError::Width { .. }), "{refused}");

    let handle = streamed(1_000, 2.0);
    let refused = handle.check(at_speed(1_000, 3.0)).unwrap_err();
    assert!(matches!(refused, ClipError::Capacity { .. }), "{refused}");
}

#[test]
#[should_panic(expected = "checked for a clip with other channels")]
fn a_value_checked_for_other_channels_is_refused() {
    let transport = Publisher::new(stopped(0.0));
    let (_node, stereo) =
        Clip::<f32>::new(&RenderConfig::default(), ChannelMap::STEREO, &transport);
    let value = clip(ClipAudio::Float(ramps(100, 2)), 0.0);
    let mut rig = Rig::mono(stopped(0.0), ramp_clip(0.0));
    rig.handle.set_checked(stereo.check(value).unwrap());
}

#[test]
#[should_panic(expected = "checked for a clip with other channels or another sample rate")]
fn a_value_checked_for_another_sample_rate_is_refused() {
    let config = RenderConfig::default();
    let rate = SampleRate::HZ_44100;
    let config = RenderConfig::new(rate, config.max_block(), config.mode());
    let transport = Publisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        MeterMap::default(),
        rate,
        Samples::new(512),
    ));
    let (_node, slow) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
    let audio = AudioBuf::from_mono(rate, &[0.0; 100]);
    let value = clip(ClipAudio::Float(audio.into()), 0.0);
    let mut rig = Rig::mono(stopped(0.0), ramp_clip(0.0));
    rig.handle.set_checked(slow.check(value).unwrap());
}

#[test]
#[should_panic(expected = "checked for a clip with another source")]
fn a_value_checked_for_a_longer_source_is_refused() {
    let value = streamed(1_001, 2.0).check(at_speed(1_001, 1.0)).unwrap();
    streamed(1_000, 2.0).set_checked(value);
}

#[test]
#[should_panic(expected = "checked for a clip with another source or capacity")]
fn a_value_checked_for_a_higher_speed_is_refused() {
    let value = streamed(1_000, 4.0).check(at_speed(1_000, 3.0)).unwrap();
    streamed(1_000, 2.0).set_checked(value);
}

#[test]
fn maps_with_the_same_segments_are_equal() {
    let map = |speed| at_speed(100, speed).map().cloned();
    assert_eq!(map(1.0), map(1.0));
    assert_ne!(map(1.0), map(2.0));
    assert_ne!(map(1.0), Some(beat_map(1.0).into()));
}
