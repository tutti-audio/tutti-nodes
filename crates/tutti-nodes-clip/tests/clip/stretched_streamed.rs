//! A stretched clip over the pages of a source: with its pages in it renders what a stretched clip
//! over memory renders, and it asks for the pages its vocoder reads. At 120 BPM a beat is 24 000
//! frames.

use crate::rig::*;
use crate::streamed::{capacity, load};
use arc_lend::Publisher;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap};
use tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_dsp_stft::{
    ColaGeometry, HopOffset, HopSize, StftGeometry, WindowLength,
};
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_nodes_clip::{
    ClipAudio, ClipError, ClipFeeder, StreamCapacity, StretchedClip, StretchedClipHandle,
    StretchedClipValue, StretchedStreamedClip, StretchedStreamedClipHandle, VocoderSettings,
};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, SampleRate, Samples, Seconds};

const FRAMES: usize = 120_000;

fn settings() -> VocoderSettings {
    VocoderSettings::new(HopOffset::spread(1))
}

/// A tone under noise, every frame and channel its own.
fn take() -> Arc<AudioBuf<f32>> {
    audio(FRAMES, 2, |n, c| {
        let mixed = (((n * 2 + c) as u32) ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
        let noise = f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5;
        (0.3 * (n as f64 * 0.098).sin() + 0.25 * noise) as f32
    })
}

fn speed(speed: f64) -> TimeMap<Seconds> {
    TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    }])
    .unwrap()
}

fn layout() -> SampleLayout {
    SampleLayout::new(Samples::new(FRAMES)).unwrap()
}

/// Pages of 1024 frames and 50 ms of lookahead, up to a speed of 4: little more than what the
/// clip reads.
fn tight() -> StreamCapacity {
    StreamCapacity {
        lookahead: Seconds::new(0.05),
        margin: Seconds::new(0.05),
        max_speed: ReadRate::clamped(4.0),
        ..capacity(1_024)
    }
}

struct Streaming {
    rig: Rig<f32, StretchedStreamedClipHandle<f32>>,
    feeder: ClipFeeder<f32, MemorySource<f32>>,
}

impl Streaming {
    fn new(at: Transport, rate: f64, start: f64) -> Self {
        Self::over(take(), at, rate, start)
    }

    fn over(audio: Arc<AudioBuf<f32>>, at: Transport, rate: f64, start: f64) -> Self {
        let transport = Publisher::new(at);
        let (mut node, mut handle, feeder) = StretchedStreamedClip::new(
            &RenderConfig::default(),
            ChannelMap::STEREO,
            &transport,
            MemorySource::new(audio),
            settings(),
            tight(),
        )
        .unwrap();
        let value = StretchedClipValue::streamed(layout(), Beat::new(start)).with_map(speed(rate));
        handle.set(value).unwrap();
        Self {
            rig: Rig::over(&mut node, handle, transport),
            feeder,
        }
    }

    /// Blocks of 64 frames up to `to`, each after the feeder has sent what it wants.
    fn to(&mut self, to: usize) {
        while self.rig.frame() < to {
            load(&mut self.feeder);
            self.rig.block(64.min(to - self.rig.frame()));
        }
    }
}

fn memory(at: Transport, rate: f64, start: f64) -> Rig<f32, StretchedClipHandle<f32>> {
    let transport = Publisher::new(at);
    let (mut node, mut handle) = StretchedClip::new(
        &RenderConfig::default(),
        ChannelMap::STEREO,
        &transport,
        settings(),
    );
    let value = StretchedClipValue::new(ClipAudio::Float(take()), layout(), Beat::new(start))
        .with_map(speed(rate));
    handle.set(value).unwrap();
    Rig::over(&mut node, handle, transport)
}

#[track_caller]
fn same(streamed: &[Vec<f64>], memory: &[Vec<f64>]) {
    assert!(memory[0].iter().any(|x| x.abs() > 0.1));
    for (streamed, memory) in streamed.iter().zip(memory) {
        let first = streamed.iter().zip(memory).position(|(a, b)| a != b);
        assert_eq!(first, None);
    }
}

/// With little room beyond what the vocoder reads, and a feeder that keeps up, a streamed clip
/// renders the bits of one in memory and misses nothing: at the slowest and fastest speeds, from
/// its start and over a loop's wrap.
#[test]
fn with_its_pages_in_it_is_the_memory_clip() {
    for rate in [0.25, 1.0, 4.0] {
        for transport in [playing(0, 0.0), looped(playing(0, 0.0), 0.0, 1.0)] {
            let mut streamed = Streaming::new(transport.clone(), rate, 0.25);
            let mut whole = memory(transport.clone(), rate, 0.25);
            streamed.to(30_000);
            whole.to(30_000);
            assert_eq!(
                streamed.rig.handle.readings.missing.get().lost,
                0,
                "speed {rate}"
            );
            assert_eq!(
                streamed.rig.handle.readings.late_primings.get(),
                whole.handle.readings.late_primings.get(),
                "speed {rate}"
            );
            same(&streamed.rig.out, &whole.out);
        }
    }
}

/// A priming spread over blocks waits for its pages: the node is not prepared while the feeder
/// does not run, and once it has, a locate into the middle of the source at speed 4 rolls with
/// nothing late or missing, as a clip in memory does.
#[test]
fn a_locate_waits_for_the_pages_its_priming_reads() {
    let lead = settings().lead(Samples::new(64)).get();
    let mut streamed = Streaming::new(stopped(0.5), 4.0, 0.0);
    streamed.rig.to(2 * lead);
    assert_eq!(streamed.rig.handle.prepared(), None);
    streamed.to(4 * lead);
    let count = streamed.rig.transport.current().locates();
    assert_eq!(streamed.rig.handle.prepared(), Some(count));

    let roll = streamed.rig.frame();
    streamed.rig.roll_at(0.5);
    let mut whole = memory(stopped(0.5), 4.0, 0.0);
    whole.to(roll);
    whole.roll_at(0.5);
    streamed.to(roll + 8_000);
    whole.to(roll + 8_000);
    assert_eq!(streamed.rig.handle.readings.late_primings.get().lost, 0);
    assert_eq!(streamed.rig.handle.readings.missing.get().lost, 0);
    same(&streamed.rig.out, &whole.out);
}

/// A seek to pages that are not in is silent and counted as missing; from the first frame whose
/// pages are in, the clip is bridged from where the map puts that frame.
#[test]
fn a_seek_past_the_pages_is_silent_until_they_arrive() {
    let at = 20_000;
    let mut streamed = Streaming::new(playing(0, 0.0), 2.0, 0.0);
    streamed.to(at);
    let missing = streamed.rig.handle.readings.missing.get().lost;
    streamed.rig.roll_at(1.5);
    // The feeder does not run.
    streamed.rig.to(at + 1_024);
    assert!(streamed.rig.out[0][at + 64..].iter().all(|&x| x == 0.0));
    assert!(streamed.rig.handle.readings.missing.get().lost >= missing + 1_024 - 64);
    let there = streamed.rig.frame();
    streamed.to(there + 1_000);
    let out = &streamed.rig.out[0];
    let first = there + out[there..].iter().position(|&x| x != 0.0).unwrap();
    // A side from silence is faded in from its first frame, whose gain is 0.
    let from = first - 1;
    let source = take();
    let position = 2 * (36_000 + from - at);
    for (n, &out) in out.iter().enumerate().take(from + 700).skip(from + 64) {
        let want = f64::from(source.as_planes().plane(0)[position + n - from]);
        assert!(
            (out - want).abs() < 1e-6,
            "frame {n}: {out} where {want} is expected"
        );
    }
}

/// Pages that come only after the vocoder was to take over leave it primed for a frame further
/// on: the source is played until then, and the two are joined there. The frames counted as
/// missing are those heard as silent.
#[test]
fn a_bridge_whose_pages_come_late_takes_over_further_on() {
    // A tone alone, whose largest step is small.
    let tone = audio(FRAMES, 2, |n, _| {
        (0.3 * (n as f64 * std::f64::consts::TAU / 100.0).sin()) as f32
    });
    let at = 20_000;
    for late in [800, 1_500, 2_500] {
        let mut streamed = Streaming::over(tone.clone(), playing(0, 0.0), 4.0, 0.0);
        streamed.to(at);
        let before = streamed.rig.handle.readings.missing.get().lost;
        streamed.rig.roll_at(1.0);
        // The feeder does not run for longer than a bridge.
        streamed.rig.to(at + late);
        streamed.to(at + 6_000);
        let out = &streamed.rig.out[0];
        let first = at + 64 + out[at + 64..].iter().position(|&x| x != 0.0).unwrap();
        let largest = out[first..]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f64::max);
        let silent = out[at + 64..].iter().filter(|&&x| x == 0.0).count() as u64;
        let counted = streamed.rig.handle.readings.missing.get().lost - before;
        // The count is of what is heard: every silent frame but the one a fade starts from.
        assert_eq!(counted, silent.saturating_sub(1), "{late}");
        // The tone's own step and a fade's.
        assert!(
            largest < 0.0295 + 0.6 / 64.0,
            "{late}: {largest} from {first}"
        );
    }
}

#[test]
fn a_streamed_value_is_checked_first_and_set_later() {
    let mut streamed = Streaming::new(playing(0, 0.0), 1.0, 0.25);
    let applied = streamed.rig.handle.applied();
    let value = |rate| StretchedClipValue::streamed(layout(), Beat::ZERO).with_map(speed(rate));
    let checked = streamed.rig.handle.check(value(2.0)).unwrap();
    streamed.to(512);
    let before = streamed.rig.handle.applied();
    assert_ne!(before, applied);
    let set = streamed.rig.handle.set_checked(checked);
    streamed.to(1_024);
    assert_eq!(streamed.rig.handle.applied(), set);
    let too_fast = streamed.rig.handle.check(value(5.0));
    assert!(matches!(too_fast, Err(ClipError::Speed { .. })));
}

#[test]
fn a_streamed_fork_plays_the_value_that_is_set() {
    let mut first = Streaming::new(playing(0, 0.0), 2.0, 0.0);
    let transport = Publisher::new(playing(0, 0.0));
    let source = MemorySource::new(take());
    let fork = first
        .rig
        .handle
        .fork(&RenderConfig::default(), &transport, source, settings());
    let (mut node, handle, feeder) = fork.unwrap();
    let rig = Rig::over(&mut node, handle, transport);
    let mut second = Streaming { rig, feeder };
    first.to(4_096);
    second.to(4_096);
    same(&first.rig.out, &second.rig.out);
}

#[test]
#[should_panic(expected = "checked for a clip with other settings of the vocoder")]
fn a_streamed_value_checked_for_another_vocoder_is_refused() {
    let window = WindowLength::new(Samples::new(2_048)).unwrap();
    let hop = HopSize::new(Samples::new(512)).unwrap();
    let geometry = StftGeometry::new(SampleRate::HZ_48000, window, hop);
    let geometry = ColaGeometry::try_from(geometry).unwrap();
    let (_node, other, _feeder) = StretchedStreamedClip::<f32>::new(
        &RenderConfig::default(),
        ChannelMap::STEREO,
        Publisher::new(playing(0, 0.0)),
        MemorySource::new(take()),
        settings().with_geometry(geometry).unwrap(),
        tight(),
    )
    .unwrap();
    let value = StretchedClipValue::streamed(layout(), Beat::ZERO);
    let checked = other.check(value).unwrap();
    let mut streamed = Streaming::new(playing(0, 0.0), 1.0, 0.0);
    streamed.rig.handle.set_checked(checked);
}
