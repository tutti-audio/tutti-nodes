//! What `set` and `prepare` refuse, by name, and what a tempo change or a transport of another
//! rate leaves silent and counted.

use crate::clip_test_setup::*;
use crate::drive::Lost;
use crate::drive::{Built, ClipValue, memory_clip};
use arc_lend::Publisher;
use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap};
use tutti_dsp_sample::{Loop, LoopMode, SampleLayout};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{PrepareError, RenderConfig, RenderMode};
use tutti_nodes_clip::{ClipAudio, ClipError};
use tutti_timeline::{SecondsPerBeat, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, SampleRate, Samples, Seconds};

fn seconds(segments: &[(f64, f64)]) -> TimeMap<Seconds> {
    TimeMap::new(segments.iter().map(|&(start, slope)| Segment {
        start: Seconds::new(start),
        source: Seconds::new(start),
        slope: SecondsPerSecond::new(slope).unwrap(),
    }))
    .unwrap()
}

/// A beat map of segments given by their start beat and their slope in seconds a beat, each
/// going on from where the one before ended.
fn beats(segments: &[(f64, f64)]) -> TimeMap<Beat> {
    let mut source = 0.0;
    let mut built = Vec::new();
    for (i, &(start, slope)) in segments.iter().enumerate() {
        if i > 0 {
            let (from, before) = segments[i - 1];
            source += (start - from) * before;
        }
        built.push(Segment {
            start: BeatDuration::new(start),
            source: Seconds::new(source),
            slope: SecondsPerBeat::new(slope).unwrap(),
        });
    }
    TimeMap::new(built).unwrap()
}

fn config_at(rate: SampleRate) -> RenderConfig {
    let config = RenderConfig::default();
    RenderConfig::new(rate, config.max_block(), RenderMode::Realtime)
}

#[test]
fn set_refuses_by_name_and_changes_nothing() {
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), ramp_clip(0.0));
    let take = ramps(60_000, 1);
    let good = || clip(ClipAudio::Float(take.clone()), 0.0);
    let session = RATE;

    let stereo = clip(ClipAudio::Float(ramps(100, 2)), 0.0);
    // A sound of another width needs a node of its own.
    assert_eq!(setup.handle.set(stereo), Err(ClipError::NeedsNewNode));
    let other = AudioBuf::from_mono(SampleRate::HZ_44100, &[0.0f32; 100]);
    assert_eq!(
        setup.handle.set(clip(ClipAudio::Float(other.into()), 0.0)),
        Err(ClipError::Rate {
            audio: SampleRate::HZ_44100,
            session,
        })
    );
    let short = SampleLayout::new(Samples::new(100)).unwrap();
    let value = ClipValue::new(ClipAudio::Float(take.clone()), short, Beat::ZERO);
    assert_eq!(
        setup.handle.set(value),
        Err(ClipError::Layout {
            layout: Samples::new(100),
            audio: Samples::new(60_000),
        })
    );
    let release = SampleLayout::new(take.frames())
        .unwrap()
        .with_loop(LoopMode::UntilRelease(
            Loop::new(Samples::new(10)..Samples::new(20)).unwrap(),
        ))
        .unwrap();
    let value = ClipValue::new(ClipAudio::Float(take.clone()), release, Beat::ZERO);
    assert_eq!(setup.handle.set(value), Err(ClipError::UntilRelease));
    for start in [f64::NAN, f64::INFINITY] {
        assert_eq!(
            setup
                .handle
                .set(clip(ClipAudio::Float(take.clone()), start)),
            Err(ClipError::Start)
        );
    }
    for length in [0.0, -1.0, f64::INFINITY] {
        let length = BeatDuration::new(length);
        assert_eq!(
            setup.handle.set(good().with_length(length)),
            Err(ClipError::Length { length })
        );
    }
    assert!(matches!(
        setup
            .handle
            .set(good().with_length(BeatDuration::new(f64::NAN))),
        Err(ClipError::Length { .. })
    ));

    // A speed out of range, in a seconds map and in a beat map at 120 BPM, two beats a second.
    assert_eq!(
        setup
            .handle
            .set(good().with_map(seconds(&[(0.0, 1.0), (1.0, 100_000.0)]))),
        Err(ClipError::Speed {
            segment: 1,
            rate: 100_000.0,
        })
    );
    assert_eq!(
        setup.handle.set(good().with_map(beats(&[(0.0, 40_000.0)]))),
        Err(ClipError::Speed {
            segment: 0,
            rate: 80_000.0,
        })
    );
    // 63 frames are refused and 64 are not.
    let frames = |n: f64| n / RATE.get();
    let short = |set: Result<_, ClipError>, at: usize, lasts: f64| {
        assert!(
            matches!(set, Err(ClipError::ShortSegment { segment, frames })
                if segment == at && (frames.get() - lasts).abs() < 1e-6),
            "{set:?}"
        );
    };
    let map = seconds(&[(0.0, 1.0), (frames(63.0), 1.0)]);
    short(setup.handle.set(good().with_map(map)), 0, 63.0);
    // 0.002 beats at 120 BPM are 48 frames.
    let map = beats(&[(0.0, 0.5), (1.0, 0.5), (1.002, 0.5)]);
    short(setup.handle.set(good().with_map(map)), 1, 48.0);

    // None of them reached the node.
    setup.to(200);
    check(setup.mono_out(), 0..200, |n| ramp(n, 0));
    let whole = good().with_map(seconds(&[(0.0, 1.0), (frames(64.0), 1.0)]));
    assert!(setup.handle.set(whole).is_ok());

    // The transport published now is at another rate.
    let transport = Transport::new(
        tutti_tempo::TempoMap::constant(tutti_units::Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_44100,
        Samples::new(512),
    );
    setup.publish(transport);
    assert_eq!(
        setup.handle.set(good()),
        Err(ClipError::TransportRate {
            transport: SampleRate::HZ_44100,
            session,
        })
    );
}

fn refusal(error: &PrepareError) -> ClipError {
    let PrepareError::Failed(source) = error else {
        panic!("{error}");
    };
    *source.downcast_ref::<ClipError>().unwrap()
}

#[test]
fn prepare_refuses_another_rate_and_a_second_processor() {
    let transport = Publisher::new(stopped(0.0));
    let (mut node, _handle) = memory_clip(ChannelMap::MONO, &transport, Built::Direct);
    let error = NodeRig::prepare(&mut node, config_at(SampleRate::HZ_44100)).err();
    assert_eq!(
        refusal(&error.unwrap()),
        ClipError::PreparedRate {
            prepared: SampleRate::HZ_44100,
            built: RATE,
        }
    );
    let first = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let error = NodeRig::prepare(&mut node, RenderConfig::default()).err();
    assert_eq!(refusal(&error.unwrap()), ClipError::InUse);
    drop(first);
    assert!(NodeRig::prepare(&mut node, RenderConfig::default()).is_ok());
}

/// The first segment of this map is 0.01 beats, 240 frames at 120 BPM. At 500 BPM it lasts 57.6
/// frames: its 58 frames are silent and counted, and the clip goes on from the next one.
#[test]
fn a_tempo_change_that_shortens_a_segment_silences_it_and_counts_it() {
    let value = ramp_clip(0.0).with_map(beats(&[(0.0, 0.5), (0.01, 0.5)]));
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    setup.command(tempo(500.0));
    setup.to(400);
    check(setup.mono_out(), 0..58, |_| 0.0);
    // Source frames a frame: 0.5 s a beat at 500 BPM.
    let speed = 0.5 * 500.0 / 60.0;
    check(setup.mono_out(), 58..400, |n| {
        mix(0.0, (speed * n as f64 + 1.0) / 65_536.0, n - 58)
    });
    assert_eq!(setup.handle.readings.out_of_range.get(), Lost { lost: 58 });
}

/// A segment that reads 60 000 source frames a frame at 120 BPM reads 100 000 at 200 BPM, past
/// the fastest a clip reads.
#[test]
fn a_tempo_change_that_takes_a_speed_out_of_range_silences_it_and_counts_it() {
    let value = ramp_clip(0.0).with_map(beats(&[(0.0, 30_000.0)]));
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    setup.to(100);
    assert_eq!(setup.handle.readings.out_of_range.get(), Lost { lost: 0 });
    setup.command(tempo(200.0));
    setup.to(300);
    assert_eq!(setup.handle.readings.out_of_range.get(), Lost { lost: 200 });
    check(setup.mono_out(), 164..300, |_| 0.0);
}

#[test]
fn a_transport_of_another_rate_gives_counted_silence() {
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), ramp_clip(0.0));
    setup.to(100);
    let other = Transport::new(
        tutti_tempo::TempoMap::constant(tutti_units::Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_44100,
        Samples::new(512),
    )
    .with_playback(rolls(0, 0.0))
    .unwrap();
    setup.publish(other);
    setup.to(400);
    check(setup.mono_out(), 100..400, |_| 0.0);
    assert_eq!(setup.handle.readings.other_rate.get(), Lost { lost: 300 });
}

#[test]
fn the_width_refusal_says_each_width_once() {
    let refused = ClipError::Width {
        audio: ChannelCount::STEREO,
        port: ChannelCount::MONO,
    };
    assert_eq!(
        refused.to_string(),
        format!(
            "audio of {:?} cannot play on a port of {:?}",
            ChannelCount::STEREO,
            ChannelCount::MONO
        )
    );
}
