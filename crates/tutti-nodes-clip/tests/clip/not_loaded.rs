//! A streamed clip that does not have what it plays: pages not loaded in time, a source that
//! fails, and the forks and notices that go with it.

use crate::clip_test_setup::*;
use crate::drive::{Built, ClipValue, Streamed, memory_clip};
use crate::streamed::*;
use arc_lend::Publisher;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tutti_buffers::{ChannelMap, InterleavedMut, SignalSpec};
use tutti_dsp_sample::{Direction, Loop, LoopMode, SampleLayout};
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_nodes_clip::tutti_stream::{AudioSource, MemorySource};
use tutti_nodes_clip::{ClipAudio, StreamCapacity};
use tutti_stream::{FeedError, FillProgress};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, LoopRegion, Machine, StopMode, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Gain, Samples, Seconds};

/// The most one frame of a mono ramp of [`LONG`] frames moves to the next, jumps and gaps
/// included: the tallest of its values, faded over 64 frames, and a little for the two ramps
/// that cross.
const STEP: f32 = 3.1 / 64.0 + 0.001;

/// A whole layout of `frames` frames from beat 0.
pub(crate) fn whole(frames: usize) -> ClipValue<Streamed> {
    let layout = SampleLayout::new(Samples::new(frames)).unwrap();
    ClipValue::streamed(layout, Beat::new(0.0))
}

/// A mono streamed clip of the ramp of [`LONG`] frames from beat 0, under `at`, set.
fn clip_of_ramp(at: Transport) -> Streaming {
    let source = MemorySource::new(ramps(LONG, 1));
    let streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), at);
    streamed.handle.set(whole(LONG)).unwrap();
    streamed
}

/// Renders blocks of 64 frames up to `until`, the feeder run before each where `fed`.
pub(crate) fn run(out: &mut Rendering, streamed: &mut Streaming, until: usize, fed: bool) {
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

/// Frames counted for the fade to silence: all of it, though its first is still the song's, as
/// the page of each was missing.
const FADE_OUT: u64 = 64;

/// Frames counted after the last whose page was missing: a fade back's length.
const FADE_IN: u64 = 64;

/// With no one filling, the clip plays what is loaded, fades out ahead of the gap, and fades in
/// again on time once its pages arrive. The gap and both fades are counted, the first frame of
/// the fade out too, though it is still the song's.
#[test]
fn without_its_pages_it_fades_to_silence_counts_it_and_comes_back_on_time() {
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
    let lost = (12_032 - gap) as u64 + FADE_OUT;
    assert_eq!(streamed.handle.readings.missing.get().lost, lost);

    run(&mut out, &mut streamed, 16_000, true);
    assert_eq!(streamed.handle.readings.missing.get().lost, lost + FADE_IN);
    for (k, sample) in out.out[0][12_032..12_096].iter().enumerate() {
        let faded = mix(0.0, ramp(12_032 + k, 0), k) as f32;
        assert!((sample - faded).abs() < 1e-5, "frame {k} of the fade");
    }
    on_time(&out.out[0], 12_096..16_000, 0);
    no_step(&out.out[0]);
}

/// Seeks with no one filling fade out what played, and count what the new place is missing.
#[test]
fn seeks_while_pages_are_not_loaded_count_their_silent_frames() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 1_024, true);
    for (at, beat) in [(1_024, 4.0), (1_536, 6.0)] {
        streamed.roll_at(at, beat);
        run(&mut out, &mut streamed, at + 512, false);
    }
    // Under the first seek's fade, only the old side is heard: the new one is missing from all
    // but the first frame.
    assert_eq!(silent(&out.out[0], 1_088..2_048), 960);
    assert_eq!(streamed.handle.readings.missing.get().lost, FADE_OUT + 960);
    run(&mut out, &mut streamed, 4_096, true);
    assert_eq!(
        streamed.handle.readings.missing.get().lost,
        FADE_OUT + 960 + FADE_IN
    );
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
    out.setup.honour_idle(true);
    let idles = |out: &mut Rendering| {
        for _ in 0..8 {
            out.block(64);
        }
        out.setup.is_skipped()
    };
    load(&mut streamed.feeder);
    assert!(idles(&mut out));
    streamed.stop_on(out.frame(), 2.0);
    out.block(64);
    assert!(!out.setup.is_skipped(), "the seek");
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
            if matches!(answer, FillProgress::PageSent) {
                answer = streamed.feeder.fill().unwrap();
            }
        }
        answer
    };
    let mut out = Rendering::over(&mut streamed.node);
    let mut answer = None;
    let mut sets = 0;
    while !matches!(answer, Some(FillProgress::WaitingForReader)) {
        assert!(sets < 16, "{answer:?} after {sets} values");
        let region = Samples::new(sets * 5_000)..Samples::new(LONG);
        let layout = SampleLayout::new(Samples::new(LONG))
            .unwrap()
            .with_region(region)
            .unwrap();
        let value = ClipValue::streamed(layout, Beat::new(0.0));
        streamed.handle.set(value).unwrap();
        answer = Some(ready_or_waiting(&mut streamed));
        sets += 1;
    }
    out.block(64);
    let answer = ready_or_waiting(&mut streamed);
    assert!(matches!(answer, FillProgress::Complete), "{answer:?}");
    // It plays the last value.
    run(&mut out, &mut streamed, 4_096, true);
    on_time(
        &out.out[0],
        256..4_096,
        0_usize.wrapping_sub((sets - 1) * 5_000),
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

impl AudioSource<f32> for Flaky {
    type Error = Gone;

    fn spec(&self) -> SignalSpec {
        AudioSource::<f32>::spec(&self.ramp)
    }

    fn frames(&self) -> Samples {
        AudioSource::<f32>::frames(&self.ramp)
    }

    fn position(&self) -> Frame {
        AudioSource::<f32>::position(&self.ramp)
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

/// A source that fails: what it gave before is played and faded out, which is counted, then
/// silence, and every fill says so until a retry.
#[test]
fn a_failed_source_plays_what_it_gave_and_faults_until_retried() {
    let (source, from) = Flaky::new(4_096, Failure::Error);
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    while out.frame() < 8_192 {
        for _ in 0..16 {
            match streamed.feeder.fill() {
                Ok(FillProgress::PageSent) => {}
                _ => break,
            }
        }
        out.block(64);
    }
    on_time(&out.out[0], 0..4_032, 0);
    assert_eq!(silent(&out.out[0], 4_096..8_192), 4_096);
    // The fade out of what it gave, and nothing of the silence: the fault tells of that.
    assert_eq!(streamed.handle.readings.missing.get().lost, FADE_OUT);
    assert!(streamed.feeder.fault().is_some());
    for _ in 0..2 {
        assert_eq!(streamed.feeder.fill(), Err(FeedError::SourceFailed));
    }
    from.store(usize::MAX, Ordering::Relaxed);
    assert_eq!(streamed.feeder.fill(), Err(FeedError::SourceFailed));
    streamed.feeder.retry();
    run(&mut out, &mut streamed, 10_000, true);
    on_time(&out.out[0], 8_256..10_000, 0);
}

/// A source that panics fails its own clip alone, and is opened again by a retry.
#[test]
fn a_source_that_panics_fails_its_own_clip() {
    let (source, from) = Flaky::new(0, Failure::Panic);
    let mut broken = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    broken.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut broken.node);
    let mut sound = clip_of_ramp(playing(0, 0.0));
    let _sound = Rendering::over(&mut sound.node);
    assert_eq!(broken.feeder.fill(), Err(FeedError::SourceFailed));
    let fault = broken.feeder.fault().expect("a fault");
    assert!(fault.to_string().contains("panicked"), "{fault}");
    assert_eq!(broken.feeder.fill(), Err(FeedError::SourceFailed));
    load(&mut sound.feeder);
    assert!(sound.feeder.fault().is_none());

    from.store(usize::MAX, Ordering::Relaxed);
    broken.feeder.retry();
    assert!(broken.feeder.fault().is_none());
    run(&mut out, &mut broken, 4_096, true);
    on_time(&out.out[0], 64..4_096, 0);
}

/// A fork plays the value set at the time over its own reading and transport, and is not reached
/// by a later one.
#[test]
fn a_fork_has_the_value_and_its_own_transport() {
    let live = clip_of_ramp(stopped(0.0));
    let transport = Publisher::new(playing(0, 1.0));
    let (node, handle, feeder) = live.handle.fork(&transport).unwrap();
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
}

/// The work of a clip with all it needs is not due again until a block misses a frame.
#[test]
fn a_miss_makes_the_work_due() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    load(&mut streamed.feeder);
    assert!(!streamed.feeder.is_due(), "nothing was missing");
    run(&mut out, &mut streamed, 12_000, false);
    assert!(streamed.feeder.is_due());
}

/// A failed clip that is tried again, and works, counts from then on as any other: the frames
/// it has no page for are counted again.
#[test]
fn a_clip_tried_again_counts_as_any_other() {
    let (source, from) = Flaky::new(4_096, Failure::Error);
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    let lost = |streamed: &Streaming| streamed.handle.readings.missing.get().lost;
    while out.frame() < 8_192 {
        let _ = streamed.feeder.fill();
        out.block(64);
    }
    assert!(streamed.feeder.fault().is_some());
    assert_eq!(lost(&streamed), FADE_OUT);

    from.store(usize::MAX, Ordering::Relaxed);
    streamed.feeder.retry();
    run(&mut out, &mut streamed, 16_384, true);
    assert!(streamed.feeder.fault().is_none());
    on_time(&out.out[0], 12_288..16_384, 0);
    let before = lost(&streamed);

    run(&mut out, &mut streamed, 24_576, false);
    let gap = (16_384..24_576).find(|n| out.out[0][*n] == 0.0).unwrap();
    let silent = silent(&out.out[0], gap..24_576) as u64;
    assert_eq!(lost(&streamed) - before, silent + FADE_OUT);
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
        silent(&out.out[0], 0..8_000) as u64 + FADE_OUT
    );
    no_step(&out.out[0]);
}

/// A page that is not in between two that are is found, though both ends of what is looked at
/// are there: seeking back to just before pages already loaded leaves such a gap while it fills.
#[test]
fn a_gap_between_two_loaded_pages_is_found() {
    let (slow, lost) = across_a_seek_back(false);
    let (kept_up, none) = across_a_seek_back(true);
    assert_eq!(none, 0);
    let changed = slow.iter().zip(&kept_up).filter(|(a, b)| a != b).count() as u64;
    assert!(changed > 0);
    // Every frame that changed, and one at each end of them.
    assert!(
        (changed..=changed + 2).contains(&lost),
        "{lost} counted of {changed} that differ"
    );
    no_step(&slow);
}

/// Plays from a page's start and seeks back by two pages, the feeder run before every block
/// where `keeps_up`, and else one step every fourth block. The output and the frames lost.
fn across_a_seek_back(keeps_up: bool) -> (Vec<f32>, u64) {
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
    while out.frame() < 4_096 {
        if keeps_up {
            load(&mut streamed.feeder);
        } else if out.frame() % 256 == 64 {
            // Each page is played around before it arrives.
            let _ = streamed.feeder.fill().unwrap();
        }
        out.block(64);
    }
    let lost = streamed.handle.readings.missing.get().lost;
    (out.out[0][..4_096].to_vec(), lost)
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

/// Renders a clip with no one filling from frame 4 096 to `arrives`, then fed up to 16 000. The
/// output and the frames counted as lost.
fn late_page(arrives: usize) -> (Vec<f32>, u64) {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    while out.frame() < arrives {
        out.block(64.min(arrives - out.frame()));
    }
    run(&mut out, &mut streamed, 16_000, true);
    let lost = streamed.handle.readings.missing.get().lost;
    (out.out[0][..16_000].to_vec(), lost)
}

/// A page that comes after the frames ahead were composed without it, at each frame about the
/// start of their fade, with no splice under way there: with none of the fade put out there is no
/// dip and nothing is lost, and from then on the frames lost are at least those that are not the
/// song's.
#[test]
fn a_late_page_counts_nothing_in_time_and_every_changed_frame_after() {
    let (never, _) = late_page(12_032);
    let fade = (4_096..12_032).find(|n| never[*n] != ramp(*n, 0) as f32);
    // The fade's first frame is the song's own.
    let fade = fade.unwrap() - 1;
    for arrives in fade - 130..fade + 200 {
        let (out, lost) = late_page(arrives);
        let changed = out
            .iter()
            .enumerate()
            .filter(|(n, sample)| **sample != ramp(*n, 0) as f32)
            .count();
        let changed = changed as u64;
        if arrives <= fade {
            assert_eq!(changed, 0, "arriving at {arrives}, fade at {fade}");
            assert_eq!(lost, 0, "arriving at {arrives}, fade at {fade}");
        } else {
            assert!(changed > 0, "arriving at {arrives}, fade at {fade}");
            // Every frame that changed, and one at each end of them.
            assert!(
                (changed..=changed + 2).contains(&lost),
                "arriving at {arrives}, fade at {fade}: {lost} counted of {changed}"
            );
        }
        no_step(&out);
    }
}

/// A page that arrives on the frame its fade would begin on, in the block a change is heard of:
/// one that moves nothing leaves the loaded clip's output and counts nothing, and after any other,
/// every frame that is not the loaded clip's is counted.
#[test]
fn a_page_in_time_at_a_change_is_spliced_from_what_was_put_out() {
    let (never, _) = late_page(12_032);
    let fade = (4_096..12_032).find(|n| never[*n] != ramp(*n, 0) as f32);
    let fade = fade.unwrap() - 1;
    let region = Some(LoopRegion::new(Beat::new(20.0), Beat::new(21.0)).unwrap());
    let at = At::NextBlock;
    let tempo = TempoMap::constant(Bpm::new(90.0).unwrap());
    let later = At::Frame(Frame::new(200_000));
    let changes = [
        (true, Command::Loop { region, at }),
        (true, Command::Loop { region: None, at }),
        (
            true,
            Command::Seek {
                to: Beat::new(20.0),
                at: later,
            },
        ),
        (true, Command::Play { at }),
        (false, Command::Tempo { map: tempo, at }),
        (
            false,
            Command::Stop {
                at,
                mode: StopMode::Stop,
            },
        ),
        (
            false,
            Command::Stop {
                at,
                mode: StopMode::Pause,
            },
        ),
        (
            false,
            Command::Seek {
                to: Beat::new(1.0),
                at,
            },
        ),
    ];
    for (moves_nothing, change) in changes {
        for arrives in [fade - 64, fade - 1, fade, fade + 1, fade + 20] {
            let mut late = clip_of_ramp(playing(0, 0.0));
            let mut out = Rendering::over(&mut late.node);
            run(&mut out, &mut late, 4_096, true);
            let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
            let audio = ClipAudio::Float(ramps(LONG, 1));
            let transport = Publisher::new(playing(0, 0.0));
            let (mut memory, handle) = memory_clip(ChannelMap::MONO, &transport, Built::Direct);
            let value = ClipValue::new(audio, layout, Beat::new(0.0));
            handle.set(value).unwrap();
            let mut loaded = Rendering::over(&mut memory);
            let mut machine = Machine::new(playing(0, 0.0));
            while out.frame() < arrives {
                out.block(64.min(arrives - out.frame()));
            }
            while loaded.frame() < arrives {
                loaded.block(64.min(arrives - loaded.frame()));
            }
            load(&mut late.feeder);
            late.command(arrives, change.clone());
            give(
                &mut machine,
                &transport,
                change.clone(),
                Frame::new(arrives as u64),
            );
            run(&mut out, &mut late, 16_000, true);
            while loaded.frame() < out.frame() {
                loaded.block(64);
            }
            let differ = (0..16_000).filter(|&n| out.out[0][n] != loaded.out[0][n]);
            let differ = differ.count() as u64;
            let lost = late.handle.readings.missing.get().lost;
            let what = format!("{change:?}, arriving at {arrives}, fade at {fade}");
            if moves_nothing && arrives <= fade {
                assert_eq!((differ, lost), (0, 0), "{what}");
            } else {
                assert!(lost >= differ, "{what}: {lost} counted of {differ}");
            }
            no_step(&out.out[0]);
        }
    }
}

/// A clip of the ramp from the beat `start`, `length` beats long if any, rendered in blocks of
/// `block` frames up to 14 000: stopped until a play published at the first frame of `play`, fed
/// while `fed` says, and sought at frame 12 000 to the beat `seek`. The output, and the frames
/// counted as lost by frame 12 000 and at the end.
fn script(
    (start, length): (f64, Option<f64>),
    play: Option<(usize, usize)>,
    seek: Option<f64>,
    fed: impl Fn(usize) -> bool,
    block: usize,
) -> (Vec<f32>, u64, u64) {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let layout = SampleLayout::new(Samples::new(LONG)).unwrap();
    let mut value = ClipValue::streamed(layout, Beat::new(start));
    if let Some(length) = length {
        value = value.with_length(BeatDuration::new(length));
    }
    streamed.handle.set(value).unwrap();
    if play.is_some() {
        streamed.stop_on(0, 0.0);
    }
    let mut out = Rendering::over(&mut streamed.node);
    let mut before = 0;
    while out.frame() < 14_000 {
        let at = out.frame();
        if let Some((published, sounds)) = play
            && published == at
        {
            streamed.roll_at(sounds, 2.25);
        }
        if let Some(beat) = seek
            && at == 12_000
        {
            before = streamed.handle.readings.missing.get().lost;
            streamed.roll_at(at, beat);
        }
        if fed(at) {
            load(&mut streamed.feeder);
        }
        // Blocks are cut at the frames where something is done, whatever their length.
        let next = [
            play.map(|(published, _)| published),
            Some(12_000),
            Some(14_000),
        ]
        .into_iter()
        .flatten()
        .filter(|&n| n > at)
        .min()
        .unwrap();
        out.block(block.min(next - at));
    }
    let lost = streamed.handle.readings.missing.get().lost;
    (out.out[0][..14_000].to_vec(), before, lost)
}

/// A clip whose start comes up while the song plays, and one a play published ahead starts, with
/// pages that come in time: nothing differs, and nothing is counted.
#[test]
fn a_page_in_time_for_what_has_not_begun_to_sound_is_not_counted() {
    for block in [1, 16, 64] {
        for (place, play, sounds) in [
            ((0.25, None), None, 6_000),
            ((0.0, None), Some((5_960, 6_000)), 6_000),
        ] {
            let (whole, _, none) = script(place, play, None, |_| true, block);
            let (out, _, lost) = script(place, play, None, |at| at >= sounds - 100, block);
            assert_eq!(none, 0);
            assert_eq!(out, whole, "blocks of {block}, play {play:?}");
            assert_eq!(lost, 0, "blocks of {block}, play {play:?}");
        }
    }
}

/// A seek past the end of a clip with a length, from a place whose pages are missing, by which
/// the node goes to sleep: the fade that is not there is counted, the same whatever the blocks.
#[test]
fn a_seek_from_a_missing_place_counts_the_fade_that_is_not_there_by_any_block() {
    let place = (0.0, Some(1.0));
    let fed = |at| at < 4_096;
    let (whole, ..) = script(place, None, Some(3.0), |_| true, 64);
    let counts = [1, 16, 64, 500].map(|block| {
        let (out, before, lost) = script(place, None, Some(3.0), fed, block);
        let after = lost - before;
        let differ = (12_000..14_000).filter(|&n| out[n] != whole[n]).count() as u64;
        assert!(differ > 0, "blocks of {block}");
        assert!(
            (differ..=64).contains(&after),
            "blocks of {block}: {after} counted of {differ} that differ"
        );
        (before, lost)
    });
    assert!(counts.iter().all(|c| *c == counts[0]), "{counts:?}");
}

/// Seeks under a gain of zero with no page in, and the gain back while one of them still waits:
/// every frame that differs from what the loaded clip puts out is counted.
#[test]
fn a_change_under_a_gain_of_zero_splices_as_the_loaded_clip_does() {
    let repeat = Loop::new(Samples::new(1_000)..Samples::new(9_276)).unwrap();
    let layout = SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_loop(LoopMode::Continuous(repeat))
        .unwrap();
    let value = ClipValue::streamed(layout, Beat::new(0.0));
    let audio = ClipAudio::Float(ramps(LONG, 1));
    let loaded = ClipValue::new(audio, layout, Beat::new(0.0));

    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    streamed.handle.set(value.clone()).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    let transport = Publisher::new(playing(0, 0.0));
    let (mut memory, memory_handle) = memory_clip(ChannelMap::MONO, &transport, Built::Direct);
    memory_handle.set(loaded.clone()).unwrap();
    let mut machine = Machine::new(playing(0, 0.0));
    let mut whole_out = Rendering::over(&mut memory);

    let mut lost = 0;
    while out.frame() < 5_000 {
        let at = out.frame();
        let gain = match at {
            3_636 => Some(Gain::new(0.0)),
            4_705 => Some(Gain::UNITY),
            _ => None,
        };
        if let Some(gain) = gain {
            streamed.handle.set(value.clone().with_gain(gain)).unwrap();
            memory_handle.set(loaded.clone().with_gain(gain)).unwrap();
        }
        if at == 4_565 {
            load(&mut streamed.feeder);
        }
        let seek = match at {
            4_565 => Some((4_583, 1.75)),
            4_672 => Some((4_753, 2.0)),
            _ => None,
        };
        if let Some((sounds, beat)) = seek {
            streamed.roll_at(sounds, beat);
            roll_at(&mut machine, &transport, beat, Frame::new(sounds as u64));
        }
        let next = [3_636, 4_565, 4_672, 4_705, 5_000]
            .into_iter()
            .find(|&n| n > at)
            .unwrap();
        let block = 16.min(next - at);
        out.block(block);
        whole_out.block(block);
        let counted = streamed.handle.readings.missing.get().lost - lost;
        lost += counted;
        let differ = (at..at + block)
            .filter(|&n| (out.out[0][n] - whole_out.out[0][n]).abs() > 1e-6)
            .count() as u64;
        assert!(
            differ <= counted,
            "block at {at}: {counted} counted of {differ} that differ"
        );
    }
}

/// Seeks before and after the first pages arrive: an old side that is silent only for its pages
/// is spliced as the loaded clip splices its own, so that the two put out the same in the fade
/// that a later seek goes on from.
#[test]
fn an_old_side_silent_for_its_pages_is_spliced_as_the_loaded_one() {
    let repeat = Loop::new(Samples::new(1_000)..Samples::new(5_724)).unwrap();
    let layout = SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_loop(LoopMode::Continuous(repeat))
        .unwrap();
    let audio = ClipAudio::Float(ramps(LONG, 1));
    let source = MemorySource::new(ramps(LONG, 1));
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
    let value = ClipValue::streamed(layout, Beat::new(0.3));
    streamed.handle.set(value).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    let transport = Publisher::new(playing(0, 0.0));
    let (mut memory, memory_handle) = memory_clip(ChannelMap::MONO, &transport, Built::Direct);
    memory_handle
        .set(ClipValue::new(audio, layout, Beat::new(0.3)))
        .unwrap();
    let mut machine = Machine::new(playing(0, 0.0));
    let mut whole_out = Rendering::over(&mut memory);

    while out.frame() < 2_600 {
        let at = out.frame();
        if at == 2_343 {
            load(&mut streamed.feeder);
        }
        let seek = match at {
            2_315 => Some((2_402, 1.5)),
            2_343 => Some((2_454, 2.25)),
            2_417 => Some((2_417, 2.0)),
            _ => None,
        };
        if let Some((sounds, beat)) = seek {
            streamed.roll_at(sounds, beat);
            roll_at(&mut machine, &transport, beat, Frame::new(sounds as u64));
        }
        let next = [2_315, 2_343, 2_417, 2_600]
            .into_iter()
            .find(|&n| n > at)
            .unwrap();
        out.block(16.min(next - at));
        whole_out.block(16.min(next - at));
    }
    for n in 2_481..2_518 {
        let (got, want) = (out.out[0][n], whole_out.out[0][n]);
        assert!((got - want).abs() < 1e-6, "frame {n}: {got} for {want}");
    }
}

/// A stream that fails is counted up to where its sound ends, whatever the length of the blocks
/// in which the clip then falls asleep.
#[test]
fn a_failed_stream_is_counted_alike_by_any_block() {
    let counts = [16, 64, 256, 500].map(|block| {
        let (source, _from) = Flaky::new(0, Failure::Error);
        let mut streamed =
            streaming_with(ChannelMap::MONO, source, short_sighted(), playing(0, 0.0));
        streamed.handle.set(whole(LONG)).unwrap();
        let mut out = Rendering::over(&mut streamed.node);
        assert_eq!(streamed.feeder.fill(), Err(FeedError::SourceFailed));
        while out.frame() < 4_000 {
            out.block(block);
        }
        streamed.handle.readings.missing.get().lost
    });
    assert_eq!(counts, [0; 4]);
}

/// The last block of a removed clip counts the frames it fades that are not the song's.
#[test]
fn a_removed_clip_counts_the_frames_it_fades_without_their_pages() {
    let mut streamed = clip_of_ramp(playing(0, 0.0));
    let mut out = Rendering::over(&mut streamed.node);
    run(&mut out, &mut streamed, 4_096, true);
    run(&mut out, &mut streamed, 8_192, false);
    let before = streamed.handle.readings.missing.get().lost;
    let output = OutputFrame::new(Frame::new(8_192), Alignment::ZERO, Arrival::ZERO);
    out.setup.end(Samples::new(512), output).unwrap();
    assert_eq!(streamed.handle.readings.missing.get().lost - before, 64);
}
