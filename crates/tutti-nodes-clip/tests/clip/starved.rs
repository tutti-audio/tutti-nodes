//! A streamed clip that does not have what it plays: pages not loaded in time, a source that
//! fails, and the forks and notices that go with it.

use crate::rig::*;
use crate::streamed::*;
use arc_lend::Publisher;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};
use tutti_buffers::{ChannelMap, InterleavedMut, SignalSpec};
use tutti_dsp_sample::{Direction, SampleLayout};
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_nodes_stream::{ClipSource, MemorySource};
use tutti_nodes_clip::{ClipError, ClipValue, Fault, FeedError, Filled, StreamCapacity};
use tutti_rt_notify::Notifiers;
use tutti_timeline::{At, Command, Machine, Transport};
use tutti_units::{Beat, Frame, Samples, Seconds};

/// The most one frame of a mono ramp of [`LONG`] frames moves to the next, jumps and gaps
/// included: the tallest of its values, faded over 64 frames, and a little for the two ramps
/// that cross.
const STEP: f32 = 3.1 / 64.0 + 0.001;

/// A whole layout of `frames` frames from beat 0.
pub(crate) fn whole(frames: usize) -> ClipValue<f32, tutti_nodes_clip::Streamed> {
    let layout = SampleLayout::new(Samples::new(frames)).unwrap();
    ClipValue::streamed(layout, Beat::new(0.0))
}

/// A mono streamed clip of the ramp of [`LONG`] frames from beat 0, under `at`, set.
fn clip_of_ramp(at: Transport) -> Streaming {
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), at);
    streamed.handle.set(whole(LONG)).unwrap();
    streamed
}

/// Renders blocks of 64 frames up to `until`, the feeder run before each where `fed`.
pub(crate) fn run<S: ClipSource<f32>>(
    out: &mut Rendering,
    streamed: &mut Streaming<S>,
    until: usize,
    fed: bool,
) {
    while out.frame() < until {
        if fed {
            load(&mut streamed.feeder);
        }
        out.block(64);
    }
}

fn silent(out: &[f32], frames: std::ops::Range<usize>) -> usize {
    out[frames].iter().filter(|sample| **sample == 0.0).count()
}

#[track_caller]
fn no_step(out: &[f32]) {
    for (n, pair) in out.windows(2).enumerate() {
        let step = (pair[1] - pair[0]).abs();
        assert!(step <= STEP, "frame {}: a step of {step}", n + 1);
    }
}

/// Checks that each of `frames` is the ramp's frame `n - back`.
#[track_caller]
pub(crate) fn on_time(out: &[f32], frames: std::ops::Range<usize>, back: usize) {
    for n in frames {
        assert_eq!(out[n], ramp(n.wrapping_sub(back), 0) as f32, "frame {n}");
    }
}

/// With no one filling, the clip plays what is loaded, fades out ahead of the gap, counts each
/// silent frame and no other, and fades in again on time once its pages arrive.
#[test]
fn starved_it_fades_to_silence_counts_it_and_comes_back_on_time() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
    run(&mut out, &mut streamed, 12_032, false);
    // The pages sent reach past the lookahead, and no further than one more.
    let gap = (4_096..12_032).find(|n| out.out[0][*n] == 0.0).unwrap();
    assert!((6_144..=8_192).contains(&gap), "silent from {gap}");
    on_time(&out.out[0], 0..gap - 64, 0);
    for (k, sample) in out.out[0][gap - 64..gap].iter().enumerate() {
        let faded = tail(ramp(gap - 64 + k, 0), k) as f32;
        assert!((sample - faded).abs() < 1e-5, "frame {k} of the fade");
    }
    assert_eq!(silent(&out.out[0], gap..12_032), 12_032 - gap);
    assert_eq!(
        streamed.handle.readings.missing.get().lost,
        (12_032 - gap) as u64
    );

    run(&mut out, &mut streamed, 16_000, true);
    assert_eq!(
        streamed.handle.readings.missing.get().lost,
        (12_032 - gap) as u64
    );
    for (k, sample) in out.out[0][12_032..12_096].iter().enumerate() {
        let faded = mix(0.0, ramp(12_032 + k, 0), k) as f32;
        assert!((sample - faded).abs() < 1e-5, "frame {k} of the fade");
    }
    on_time(&out.out[0], 12_096..16_000, 0);
    no_step(&out.out[0]);
}

/// Seeks with no one filling fade out what played, and count what is then silent.
#[test]
fn seeks_while_starved_count_their_silent_frames() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 1_024, true);
    for (at, beat) in [(1_024, 4.0), (1_536, 6.0)] {
        streamed.roll_at(at, beat);
        run(&mut out, &mut streamed, at + 512, false);
    }
    // The first seek is faded over 64 frames, which are not missing.
    assert_eq!(silent(&out.out[0], 1_088..2_048), 960);
    assert_eq!(streamed.handle.readings.missing.get().lost, 960);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(streamed.handle.readings.missing.get().lost, 960);
    // Beat 6 is frame 144 000, on frame 1 536.
    on_time(&out.out[0], 2_112..4_096, 1_536_usize.wrapping_sub(144_000));
}

/// A seek to 10 frames before a page that is not in is silent rather than ten frames of audio,
/// and pages that arrive while the old side fades make no step.
#[test]
fn a_gap_just_past_a_seek_and_an_arrival_mid_fade_make_no_step() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 1_024, true);
    // Frame 4 086, ten before the end of the fourth page, the last one sent.
    streamed.roll_at(1_024, 4_086.0 / BEAT as f64);
    out.block(16);
    // Only the old side is heard: the ten frames that are in are not played up to the gap.
    for (k, sample) in out.out[0][1_024..1_040].iter().enumerate() {
        let faded = tail(ramp(1_024 + k, 0), k) as f32;
        assert!((sample - faded).abs() < 1e-5, "frame {k} of the fade");
    }
    load(&mut streamed.feeder);
    run(&mut out, &mut streamed, 4_096, true);
    no_step(&out.out[0]);
    on_time(&out.out[0], 1_200..4_096, 1_024_usize.wrapping_sub(4_086));
}

/// Stopped and prepared, the node idles; a seek wakes it, and it idles again once the feeder
/// has loaded what a play from there reads, and a play then has every frame.
#[test]
fn stopped_it_wakes_for_a_seek_and_for_its_pages() {
    let mut streamed = clip_of_ramp(stopped(0.0));
    let mut out = Rendering::over(&mut streamed.node);
    out.rig.honour_idle(true);
    let idles = |out: &mut Rendering| {
        for _ in 0..8 {
            out.block(64);
        }
        out.rig.is_skipped()
    };
    load(&mut streamed.feeder);
    assert!(idles(&mut out));
    streamed.stop_on(out.frame(), 2.0);
    out.block(64);
    assert!(!out.rig.is_skipped(), "the seek");
    assert!(!idles(&mut out), "its pages are not in");
    load(&mut streamed.feeder);
    assert!(idles(&mut out));
    let at = out.frame();
    streamed.roll_at(at, 2.0);
    out.block(512);
    for (n, sample) in out.out[0][at..].iter().enumerate().skip(64) {
        assert_eq!(*sample, ramp(48_000 + n, 0) as f32, "frame {n}");
    }
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}

/// Values set before the node has rendered, each reading somewhere else: the slots and buffers
/// run out with their swaps unanswered, so the feeder waits for a block and is then ready.
#[test]
fn sets_before_the_first_block_wait_for_it() {
    let source = MemorySource::new(ramps(LONG, 1));
    let capacity = StreamCapacity {
        lookahead: Seconds::new(0.0),
        margin: Seconds::new(0.0),
        ..capacity(1_024)
    };
    let mut streamed = streaming_with(ChannelMap::MONO, source, capacity, playing(0, 0.0));
    let ready_or_waiting = |streamed: &mut Streaming| {
        let mut answer = streamed.feeder.fill().unwrap();
        for _ in 0..64 {
            if matches!(answer, Filled::Read { .. }) {
                answer = streamed.feeder.fill().unwrap();
            }
        }
        answer
    };
    let mut answer = None;
    let mut sets = 0;
    let mut last = None;
    while !matches!(answer, Some(Filled::Waiting { .. })) {
        assert!(sets < 16, "{answer:?} after {sets} values");
        let region = Samples::new(sets * 5_000)..Samples::new(LONG);
        let layout = SampleLayout::new(Samples::new(LONG))
            .unwrap()
            .with_region(region)
            .unwrap();
        let value = ClipValue::streamed(layout, Beat::new(0.0));
        last = Some(streamed.handle.set(value).unwrap());
        answer = Some(ready_or_waiting(&mut streamed));
        sets += 1;
    }
    let mut out = Rendering::over(&mut streamed.node);
    out.block(64);
    let answer = ready_or_waiting(&mut streamed);
    assert!(
        matches!(answer, Filled::Ready { sent, .. } if Some(sent) == last),
        "{answer:?}"
    );
}

/// A seek queued for a frame and published ahead of it is loaded ahead, so a render that fills
/// before each block misses nothing. One the feeder is not told of in time raises `missing`.
#[test]
fn a_queued_seek_is_loaded_ahead_and_one_told_too_late_is_counted() {
    for told in [true, false] {
        let mut machine = Machine::new(playing(0, 0.0));
        let at = Frame::new(4_096);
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
        let mut streamed = clip_of_ramp(playing(0, 0.0));
        if told {
            streamed.transport.publish(queued);
        }
        let mut out = Rendering::over(&mut streamed.node);
        while out.frame() < 8_192 {
            if told || !(4_096..4_288).contains(&out.frame()) {
                load(&mut streamed.feeder);
            }
            if out.frame() == 4_096 {
                let applied = machine.advance(at).unwrap().clone();
                streamed.transport.publish(applied);
            }
            out.block(64);
        }
        let missing = streamed.handle.readings.missing.get().lost;
        if told {
            assert_eq!(missing, 0);
            on_time(&out.out[0], 4_160..8_192, 4_096_usize.wrapping_sub(96_000));
        } else {
            assert!(missing > 0, "nothing counted");
        }
    }
}

/// A clip that has ended, and a stopped one, are silent and miss nothing.
#[test]
fn past_its_end_it_is_silent_and_counts_nothing() {
    let source = MemorySource::new(ramps(2_000, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    streamed.handle.set(whole(2_000)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(silent(&out.out[0], 2_064..4_096), 2_032);
    streamed.stop_on(out.frame(), 0.0);
    run(&mut out, &mut streamed, 4_608, false);
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}

/// What a [`Flaky`] source does when it is read at or past its frame.
#[derive(Clone, Copy, Debug)]
enum Failure {
    Error,
    Panic,
}

#[derive(Debug, thiserror::Error)]
#[error("the disk went away")]
struct Gone;

/// The ramp, which fails from frame `from` on for as long as `from` says so.
struct Flaky {
    ramp: MemorySource<f32>,
    from: Arc<AtomicUsize>,
    how: Failure,
}

impl Flaky {
    fn new(from: usize, how: Failure) -> (Self, Arc<AtomicUsize>) {
        let from = Arc::new(AtomicUsize::new(from));
        let source = Self {
            ramp: MemorySource::new(ramps(LONG, 1)),
            from: Arc::clone(&from),
            how,
        };
        (source, from)
    }
}

impl ClipSource<f32> for Flaky {
    type Error = Gone;

    fn spec(&self) -> SignalSpec {
        ClipSource::<f32>::spec(&self.ramp)
    }

    fn frames(&self) -> Samples {
        ClipSource::<f32>::frames(&self.ramp)
    }

    fn position(&self) -> Frame {
        ClipSource::<f32>::position(&self.ramp)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Gone> {
        self.ramp.seek(frame).map_err(|_| Gone)
    }

    fn read(&mut self, mut out: InterleavedMut<'_, f32>) -> Result<Samples, Gone> {
        let at = self.position().get() as usize;
        let from = self.from.load(Ordering::Relaxed);
        if at + out.frames().get() > from {
            match self.how {
                Failure::Error => return Err(Gone),
                Failure::Panic => panic!("a decoder's bug"),
            }
        }
        self.ramp.read(out.reborrow()).map_err(|_| Gone)
    }
}

/// A source that fails: what it gave before is played, then silence that is counted, and every
/// fill says so until a retry.
#[test]
fn a_failed_source_plays_what_it_gave_and_faults_until_retried() {
    let (source, from) = Flaky::new(4_096, Failure::Error);
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    while out.frame() < 8_192 {
        for _ in 0..16 {
            match streamed.feeder.fill() {
                Ok(Filled::Read { .. }) => {}
                _ => break,
            }
        }
        out.block(64);
    }
    on_time(&out.out[0], 0..4_032, 0);
    assert_eq!(silent(&out.out[0], 4_096..8_192), 4_096);
    assert_eq!(
        streamed.handle.readings.missing.get().lost,
        silent(&out.out[0], 0..8_192) as u64
    );
    assert!(matches!(streamed.feeder.fault(), Some(Fault::Source(_))));
    for _ in 0..2 {
        assert_eq!(streamed.feeder.fill(), Err(FeedError::Faulted));
    }
    from.store(usize::MAX, Ordering::Relaxed);
    assert_eq!(streamed.feeder.fill(), Err(FeedError::Faulted));
    streamed.feeder.retry().unwrap();
    run(&mut out, &mut streamed, 10_000, true);
    on_time(&out.out[0], 8_256..10_000, 0);
}

/// A source that panics is not read again, and only its own feeder is faulted.
#[test]
fn a_source_that_panics_faults_its_own_feeder() {
    let (source, _) = Flaky::new(0, Failure::Panic);
    let mut broken = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    broken.handle.set(whole(LONG)).unwrap();
    let mut sound = clip_of_ramp(playing(0, 0.0));
    assert_eq!(broken.feeder.fill(), Err(FeedError::Faulted));
    assert!(matches!(broken.feeder.fault(), Some(Fault::Panicked(_))));
    assert!(broken.feeder.retry().is_err());
    assert_eq!(broken.feeder.fill(), Err(FeedError::Faulted));
    load(&mut sound.feeder);
    assert!(sound.feeder.fault().is_none());
}

/// A fork plays the value set at the time over its own source and transport, and is not reached
/// by a later one. A source of another width or length is refused.
#[test]
fn a_fork_has_the_value_and_its_own_transport() {
    let mut live = clip_of_ramp(stopped(0.0));
    let config = RenderConfig::default();
    let transport = Publisher::new(playing(0, 1.0));
    let take = ramps(LONG, 1);
    let (node, handle, feeder) = live
        .handle
        .fork(&config, &transport, MemorySource::new(Arc::clone(&take)))
        .unwrap();
    let mut fork = Streaming {
        node,
        handle,
        feeder,
        transport,
        machine: Machine::new(playing(0, 1.0)),
    };
    let region = Samples::new(100)..Samples::new(LONG);
    let layout = SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_region(region)
        .unwrap()
        .with_direction(Direction::Reverse)
        .unwrap();
    live.handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut out = Rendering::over(&mut fork.node);
    run(&mut out, &mut fork, 4_096, true);
    on_time(&out.out[0], 64..4_096, 0_usize.wrapping_sub(BEAT));
    assert_eq!(fork.handle.readings.missing.get().lost, 0);

    let refused = live
        .handle
        .fork(&config, &fork.transport, MemorySource::new(ramps(100, 1)))
        .err();
    assert!(
        matches!(refused, Some(ClipError::OtherSource { .. })),
        "{refused:?}"
    );
    let refused = live
        .handle
        .fork(&config, &fork.transport, MemorySource::new(ramps(LONG, 2)))
        .err();
    assert!(
        matches!(refused, Some(ClipError::Width { .. })),
        "{refused:?}"
    );
}

/// A feeder given a notifier is woken by a block with a missing frame, and by no other.
#[test]
fn a_miss_is_notified() {
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    streamed.feeder = streamed.feeder.with_notify(notifier);
    let mut woken = move || {
        let mut cx = Context::from_waker(Waker::noop());
        pin!(listener.notified()).poll(&mut cx) == Poll::Ready(())
    };
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    assert!(!woken(), "nothing was missing");
    run(&mut out, &mut streamed, 12_000, false);
    assert!(woken());
}

/// A page shorter than what is checked at once is found missing all the same.
#[test]
fn pages_of_64_frames_are_each_looked_at() {
    let source = MemorySource::new(ramps(LONG, 1));
    let capacity = StreamCapacity {
        page: NonZeroUsize::new(64).unwrap(),
        ..short_sighted()
    };
    let mut streamed = streaming_with(ChannelMap::MONO, source, capacity, playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 512, true);
    run(&mut out, &mut streamed, 8_000, false);
    assert_eq!(
        streamed.handle.readings.missing.get().lost,
        silent(&out.out[0], 0..8_000) as u64
    );
    no_step(&out.out[0]);
}

/// A page that is not in between two that are is found, though both ends of what is looked at
/// are there: seeking back to just before pages already loaded leaves such a gap while it fills.
#[test]
fn a_gap_between_two_loaded_pages_is_found() {
    let source = MemorySource::new(ramps(LONG, 1));
    let capacity = StreamCapacity {
        page: NonZeroUsize::new(64).unwrap(),
        ..short_sighted()
    };
    // Frame 6 272, where a page starts.
    let at = playing(0, 6_272.0 / BEAT as f64);
    let mut streamed = streaming_with(ChannelMap::MONO, source, capacity, at);
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 64, true);
    // Back by two pages, less the few frames the first block then starts with.
    streamed.roll_at(64, 6_086.0 / BEAT as f64);
    // One step every fourth block, so that each page is played around before it arrives.
    while out.frame() < 4_096 {
        if out.frame() % 256 == 64 {
            let _ = streamed.feeder.fill().unwrap();
        }
        out.block(64);
    }
    // Besides the missing frames, only the first of each fade in is silent.
    let missing = streamed.handle.readings.missing.get().lost;
    let uncounted = silent(&out.out[0], 0..4_096) as u64 - missing;
    assert!(
        missing > 0 && uncounted <= 8,
        "{missing} missing, {uncounted} more"
    );
    no_step(&out.out[0]);
}

/// The old side of a region's end that is inside the file is loaded, though it is on the next
/// page, and fades out as a memory clip's does.
#[test]
fn the_frames_past_a_region_end_are_loaded_for_its_fade() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let region = Samples::new(0)..Samples::new(4_090);
    let layout = SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_region(region)
        .unwrap();
    streamed
        .handle
        .set(ClipValue::streamed(layout, Beat::new(0.0)))
        .unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 8_192, true);
    on_time(&out.out[0], 64..4_090, 0);
    for (k, sample) in out.out[0][4_090..4_154].iter().enumerate() {
        let faded = tail(ramp(4_090 + k, 0), k) as f32;
        assert!((sample - faded).abs() < 1e-5, "frame {k} of the fade");
    }
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
}
