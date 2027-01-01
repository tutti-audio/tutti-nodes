//! A stretched clip over the pages of a source: with its pages in it renders what a stretched clip
//! over memory renders, and it asks for the pages its vocoder reads. At 120 BPM a beat is 24 000
//! frames.

use crate::clip_test_setup::*;
use crate::drive::{
    Built, ClipFeeder, ClipHandle, ClipValue, StreamedClipHandle, memory_clip, streamed_clip,
};
use crate::streamed::{capacity, load};
use arc_lend::Publisher;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap};
use tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_nodes_clip::tutti_stream::MemorySource;
use tutti_nodes_clip::{ClipAudio, ClipError, StreamCapacity, VocoderSettings};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Samples, Seconds};

/// More pages than the clip's slots hold, so that the whole sound is never kept.
const FRAMES: usize = 400_000;

fn settings() -> VocoderSettings {
    VocoderSettings::new()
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
    setup: ClipTestSetup<f32, StreamedClipHandle>,
    feeder: ClipFeeder,
}

impl Streaming {
    fn new(at: Transport, rate: f64, start: f64) -> Self {
        Self::over(take(), at, rate, start)
    }

    fn over(audio: Arc<AudioBuf<f32>>, at: Transport, rate: f64, start: f64) -> Self {
        let transport = Publisher::new(at);
        let (mut node, handle, feeder) = streamed_clip(
            ChannelMap::STEREO,
            &transport,
            MemorySource::new(audio),
            tight(),
            Built::Kept(settings()),
        )
        .unwrap();
        let value = ClipValue::streamed(layout(), Beat::new(start)).with_map(speed(rate));
        handle.set(value).unwrap();
        Self {
            setup: ClipTestSetup::over(&mut node, handle, transport),
            feeder,
        }
    }

    /// Blocks of 64 frames up to `to`, each after the feeder has sent what it needs.
    fn to(&mut self, to: usize) {
        while self.setup.frame() < to {
            load(&mut self.feeder);
            self.setup.block(64.min(to - self.setup.frame()));
        }
    }
}

fn memory(at: Transport, rate: f64, start: f64) -> ClipTestSetup<f32, ClipHandle> {
    let transport = Publisher::new(at);
    let (mut node, handle) = memory_clip(ChannelMap::STEREO, &transport, Built::Kept(settings()));
    let value =
        ClipValue::new(ClipAudio::Float(take()), layout(), Beat::new(start)).with_map(speed(rate));
    handle.set(value).unwrap();
    ClipTestSetup::over(&mut node, handle, transport)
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
                streamed.setup.handle.readings.missing.get().lost,
                0,
                "speed {rate}"
            );
            assert_eq!(
                streamed.setup.handle.readings.unprepared_starts.get(),
                whole.handle.readings.unprepared_starts.get(),
                "speed {rate}"
            );
            same(&streamed.setup.out, &whole.out);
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
    streamed.setup.to(2 * lead);
    assert_eq!(streamed.setup.handle.prepared(), None);
    streamed.to(4 * lead);
    let id = streamed.setup.transport.current().locate_id();
    assert_eq!(streamed.setup.handle.prepared(), Some(id));

    let roll = streamed.setup.frame();
    streamed.setup.roll_at(0.5);
    let mut whole = memory(stopped(0.5), 4.0, 0.0);
    whole.to(roll);
    whole.roll_at(0.5);
    streamed.to(roll + 8_000);
    whole.to(roll + 8_000);
    assert_eq!(
        streamed.setup.handle.readings.unprepared_starts.get().lost,
        0
    );
    assert_eq!(streamed.setup.handle.readings.missing.get().lost, 0);
    same(&streamed.setup.out, &whole.out);
}

/// A seek to pages that are not in is silent and counted as missing; from the first frame whose
/// pages are in, the clip is filled at unit step from where the map puts that frame.
#[test]
fn a_seek_past_the_pages_is_silent_until_they_arrive() {
    let at = 20_000;
    let mut streamed = Streaming::new(playing(0, 0.0), 2.0, 0.0);
    streamed.to(at);
    let missing = streamed.setup.handle.readings.missing.get().lost;
    streamed.setup.roll_at(1.5);
    // The feeder does not run.
    streamed.setup.to(at + 1_024);
    assert!(streamed.setup.out[0][at + 64..].iter().all(|&x| x == 0.0));
    assert!(streamed.setup.handle.readings.missing.get().lost >= missing + 1_024 - 64);
    let there = streamed.setup.frame();
    streamed.to(there + 1_000);
    let out = &streamed.setup.out[0];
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
/// missing are those heard as silent, and those of the fades about them.
#[test]
fn a_unit_step_fill_whose_pages_come_late_takes_over_further_on() {
    // A tone alone, whose largest step is small.
    let tone = audio(FRAMES, 2, |n, _| {
        (0.3 * (n as f64 * std::f64::consts::TAU / 100.0).sin()) as f32
    });
    let at = 20_000;
    for late in [800, 1_500, 2_500] {
        let mut streamed = Streaming::over(tone.clone(), playing(0, 0.0), 4.0, 0.0);
        streamed.to(at);
        let before = streamed.setup.handle.readings.missing.get().lost;
        streamed.setup.roll_at(1.0);
        // The feeder does not run for longer than a unit-step fill.
        streamed.setup.to(at + late);
        streamed.to(at + 6_000);
        let out = &streamed.setup.out[0];
        let first = at + 64 + out[at + 64..].iter().position(|&x| x != 0.0).unwrap();
        let largest = out[first..]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f64::max);
        let silent = out[at + 64..].iter().filter(|&&x| x == 0.0).count() as u64;
        // The source is there for the first two. Without the last one, nothing here would be late.
        assert_eq!(silent > 0, late == 2_500, "{late}: {silent}");
        let counted = streamed.setup.handle.readings.missing.get().lost - before;
        // The count is of what is heard: with a gap, 63 frames fading out and 64 back in, one of
        // them silent.
        let fades = if silent > 0 { 63 + 64 - 1 } else { 0 };
        // Every one of them, and at most one more at each end, the count being an upper bound.
        let least = silent + fades;
        let most = if silent > 0 { least + 2 } else { 0 };
        assert!(
            (least..=most).contains(&counted),
            "{late}: {counted} counted of {least}"
        );
        // The tone's own step and a fade's.
        assert!(
            largest < 0.0295 + 0.6 / 64.0,
            "{late}: {largest} from {first}"
        );
    }
}

/// A page that comes after the frames ahead were composed without it, and before any of their
/// fade is put out, with no splice under way there, leaves a kept pitch too as a page that came
/// before they were composed: the
/// vocoder renders those frames a second time, and nothing is lost.
#[test]
fn a_late_page_that_comes_before_its_fade_leaves_no_trace() {
    for rate in [0.25, 1.0, 4.0] {
        let late = |arrives: usize| {
            let mut streamed = Streaming::new(playing(0, 0.0), rate, 0.0);
            streamed.to(10_000);
            streamed.setup.to(arrives);
            streamed.to(60_000);
            let lost = streamed.setup.handle.readings.missing.get().lost;
            (streamed.setup.out, lost)
        };
        let mut whole = memory(playing(0, 0.0), rate, 0.0);
        whole.to(60_000);
        let (never, _) = late(60_000);
        let changed = never[0].iter().zip(&whole.out[0]).position(|(a, b)| a != b);
        // The fade's first frame is the song's own.
        let fade = changed.unwrap() - 1;
        // Before the frames of the fade are composed.
        let (in_time, _) = late(fade - 100);
        for arrives in [fade - 64, fade - 63, fade - 32, fade - 1, fade] {
            let (out, lost) = late(arrives);
            same(&out, &in_time);
            assert_eq!(
                lost, 0,
                "speed {rate}, arriving at {arrives}, fade at {fade}"
            );
        }
        let (_, lost) = late(fade + 1);
        assert!(lost > 0, "speed {rate}");
    }
}

#[test]
fn a_streamed_value_is_checked_first_and_set_later() {
    let mut streamed = Streaming::new(playing(0, 0.0), 1.0, 0.25);
    let applied = streamed.setup.handle.running().generation;
    let value = |rate| ClipValue::streamed(layout(), Beat::ZERO).with_map(speed(rate));
    let checked = streamed.setup.handle.check(value(2.0)).unwrap();
    streamed.to(512);
    let before = streamed.setup.handle.running().generation;
    assert_ne!(before, applied);
    let set = streamed.setup.handle.set_checked(checked);
    streamed.to(1_024);
    assert_eq!(streamed.setup.handle.running().generation, set);
    let too_fast = streamed.setup.handle.check(value(5.0));
    assert!(matches!(too_fast, Err(ClipError::Speed { .. })));
}

#[test]
fn a_streamed_fork_plays_the_value_that_is_set() {
    let mut first = Streaming::new(playing(0, 0.0), 2.0, 0.0);
    let transport = Publisher::new(playing(0, 0.0));
    let fork = first.setup.handle.fork(&transport);
    let (mut node, handle, feeder) = fork.unwrap();
    let setup = ClipTestSetup::over(&mut node, handle, transport);
    let mut second = Streaming { setup, feeder };
    first.to(4_096);
    second.to(4_096);
    same(&first.setup.out, &second.setup.out);
}
