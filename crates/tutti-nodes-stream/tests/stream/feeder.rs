//! A paged source: what reaches the slots, what each side may hold at once, and what a source
//! that fails, ends early or panics leaves.

use std::cell::Cell;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{AudioBuf, ChannelCount, InterleavedMut, Planes, SignalSpec};
use tutti_nodes_stream::tutti_dsp_sample::FrameAccess;
use tutti_nodes_stream::{
    ClipSource, Fault, FeedError, Feeder, FillProgress, LoadRequest, MemorySource, Pages,
    SourcePanicked,
};
use tutti_units::{Frame, SampleRate, Samples};

const PAGE: usize = 16;
const FRAMES: usize = 200;

fn value(n: usize, c: usize) -> f32 {
    (c * 1_000 + n + 1) as f32
}

fn take() -> MemorySource<f32> {
    let samples: Vec<f32> = (0..2)
        .flat_map(|c| (0..FRAMES).map(move |n| value(n, c)))
        .collect();
    let planes = Planes::new(&samples, ChannelCount::STEREO).unwrap();
    MemorySource::new(AudioBuf::from_planes(SampleRate::HZ_48000, planes))
}

/// What a test makes a source do at a frame.
#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    Nothing,
    Fails(usize),
    Ends(usize),
    Panics(usize),
}

#[derive(Debug, thiserror::Error)]
#[error("the disk failed")]
struct Failed;

struct Source {
    audio: MemorySource<f32>,
    trouble: Rc<Cell<Trouble>>,
}

impl ClipSource<f32> for Source {
    type Error = Failed;

    fn spec(&self) -> SignalSpec {
        ClipSource::<f32>::spec(&self.audio)
    }

    fn frames(&self) -> Samples {
        ClipSource::<f32>::frames(&self.audio)
    }

    fn position(&self) -> Frame {
        ClipSource::<f32>::position(&self.audio)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Failed> {
        ClipSource::<f32>::seek(&mut self.audio, frame).map_err(|_| Failed)
    }

    fn read(&mut self, mut out: InterleavedMut<'_, f32>) -> Result<Samples, Failed> {
        let start = ClipSource::<f32>::position(&self.audio).get() as usize;
        let end = start + out.frames().get();
        let at = match self.trouble.get() {
            Trouble::Fails(at) | Trouble::Ends(at) | Trouble::Panics(at) if at < end => at,
            _ => return ClipSource::<f32>::read(&mut self.audio, out).map_err(|_| Failed),
        };
        assert!(
            !matches!(self.trouble.get(), Trouble::Panics(_)),
            "bad block"
        );
        let before = at.saturating_sub(start);
        let channels = out.channels();
        let part = &mut out.samples_mut()[..before * channels.count()];
        let part = InterleavedMut::new(part, channels).unwrap();
        ClipSource::<f32>::read(&mut self.audio, part).map_err(|_| Failed)?;
        match self.trouble.get() {
            Trouble::Fails(_) => Err(Failed),
            _ => Ok(Samples::new(before)),
        }
    }
}

fn source() -> (Source, Rc<Cell<Trouble>>) {
    let trouble = Rc::new(Cell::new(Trouble::Nothing));
    let source = Source {
        audio: take(),
        trouble: Rc::clone(&trouble),
    };
    (source, trouble)
}

fn pair(ahead: usize, pinned: usize) -> (Feeder<f32, Source>, Pages<f32>, Rc<Cell<Trouble>>) {
    let (source, trouble) = source();
    let (feeder, pages) = Feeder::new(
        source,
        NonZeroUsize::new(PAGE).unwrap(),
        NonZeroUsize::new(ahead).unwrap(),
        pinned,
    )
    .unwrap();
    (feeder, pages, trouble)
}

fn span(frames: Range<usize>) -> [Range<Samples>; 1] {
    [Samples::new(frames.start)..Samples::new(frames.end)]
}

fn fill<T: ClipSource<f32>>(
    feeder: &mut Feeder<f32, T>,
    frames: &[Range<Samples>],
) -> Result<FillProgress, FeedError> {
    feeder.fill(&mut LoadRequest::new(frames), &mut [])
}

/// Steps until nothing more is sent without the reading side, and says how many swaps were.
fn send_all(feeder: &mut Feeder<f32, Source>, frames: &[Range<Samples>]) -> (usize, FillProgress) {
    for sent in 0..FRAMES {
        match fill(feeder, frames).unwrap() {
            FillProgress::PageSent => {}
            done => return (sent, done),
        }
    }
    panic!("no end to the pages sent");
}

fn drain(pages: &mut Pages<f32>) {
    assert_no_alloc(|| pages.drain());
}

/// Fills and drains until everything wanted is in the slots.
fn load_all(feeder: &mut Feeder<f32, Source>, pages: &mut Pages<f32>, frames: &[Range<Samples>]) {
    for _ in 0..FRAMES {
        let (_, done) = send_all(feeder, frames);
        drain(pages);
        if done == FillProgress::Complete {
            return;
        }
    }
    panic!("the wanted pages are never all sent");
}

/// Checks that exactly `present` of the source's frames are in the slots, with its samples.
#[track_caller]
fn has(pages: &Pages<f32>, present: &[(usize, usize)]) {
    for n in 0..FRAMES {
        let there = present
            .iter()
            .any(|&(start, end)| (start..end).contains(&n));
        for c in 0..2 {
            let want = there.then(|| value(n, c));
            assert_eq!(pages.slots().get(c, n), want, "frame {n} of channel {c}");
        }
    }
}

#[test]
fn the_wanted_pages_reach_the_slots_with_the_sources_samples() {
    let (mut feeder, mut pages, _) = pair(4, 0);
    assert!(!pages.has_swaps());
    let (sent, done) = send_all(&mut feeder, &span(20..50));
    assert_eq!((sent, done), (3, FillProgress::Complete));
    assert!(pages.has_swaps());
    has(&pages, &[]);
    drain(&mut pages);
    assert!(!pages.has_swaps());
    has(&pages, &[(16, 64)]);
    // The last page of the source is shorter than the others.
    load_all(&mut feeder, &mut pages, &span(190..300));
    has(&pages, &[(176, 200)]);
}

#[test]
fn a_slot_has_one_swap_on_its_way() {
    let (mut feeder, mut pages, _) = pair(2, 0);
    assert_eq!(
        send_all(&mut feeder, &span(0..32)),
        (2, FillProgress::Complete)
    );
    // Other frames are asked for before an answer: nothing more is sent.
    assert_eq!(
        send_all(&mut feeder, &span(64..96)),
        (0, FillProgress::WaitingForReader)
    );
    drain(&mut pages);
    has(&pages, &[(0, 32)]);
    assert_eq!(
        send_all(&mut feeder, &span(64..96)),
        (2, FillProgress::Complete)
    );
    drain(&mut pages);
    has(&pages, &[(64, 96)]);
}

#[test]
fn the_buffers_are_one_a_slot_and_two_more_and_none_when_nothing_is_wanted() {
    let (mut feeder, mut pages, _) = pair(4, 0);
    load_all(&mut feeder, &mut pages, &span(0..64));
    assert_eq!(feeder.buffers(), 4);
    assert_eq!(
        send_all(&mut feeder, &span(64..128)),
        (2, FillProgress::WaitingForReader)
    );
    assert_eq!(feeder.buffers(), 6);
    load_all(&mut feeder, &mut pages, &span(64..128));
    has(&pages, &[(64, 128)]);
    assert_eq!(feeder.buffers(), 6, "two of them are spare");

    load_all(&mut feeder, &mut pages, &[]);
    has(&pages, &[]);
    assert_eq!(fill(&mut feeder, &[]), Ok(FillProgress::Complete));
    assert_eq!(feeder.buffers(), 0);
}

#[test]
fn what_does_not_fit_is_refused_and_marked() {
    let (mut feeder, mut pages, _) = pair(2, 1);
    let ahead = span(0..64);
    let (big, small) = (span(100..140), span(180..190));
    let mut ahead = LoadRequest::new(&ahead);
    let mut targets = [LoadRequest::new(&big), LoadRequest::new(&small)];
    while feeder.fill(&mut ahead, &mut targets).unwrap() == FillProgress::PageSent {}
    drain(&mut pages);
    assert_eq!(
        ahead.first_not_loaded.map(|r| r.frame),
        Some(Samples::new(32))
    );
    assert_eq!(
        targets[0].first_not_loaded.map(|r| r.frame),
        Some(Samples::new(112))
    );
    assert_eq!(targets[1].first_not_loaded, None);
    has(&pages, &[(0, 32), (176, 192)]);
}

#[test]
fn dropped_pages_are_answered_by_name() {
    let (mut feeder, pages, _) = pair(2, 0);
    drop(pages);
    assert_eq!(
        fill(&mut feeder, &span(0..16)),
        Err(FeedError::ReaderDropped)
    );
}

#[test]
fn a_read_that_fails_sends_the_frames_before_it_and_stands_until_retried() {
    let (mut feeder, mut pages, trouble) = pair(4, 0);
    trouble.set(Trouble::Fails(20));
    let wanted = span(0..48);
    assert_eq!(fill(&mut feeder, &wanted), Ok(FillProgress::PageSent));
    assert_eq!(fill(&mut feeder, &wanted), Err(FeedError::SourceFailed));
    drain(&mut pages);
    has(&pages, &[(0, 20)]);
    trouble.set(Trouble::Nothing);
    assert_eq!(fill(&mut feeder, &wanted), Err(FeedError::SourceFailed));
    assert!(matches!(feeder.fault(), Some(Fault::Source(Failed))));
    feeder.retry().unwrap();
    load_all(&mut feeder, &mut pages, &wanted);
    has(&pages, &[(0, 48)]);
}

#[test]
fn a_source_that_ends_early_is_a_fault() {
    let (mut feeder, mut pages, trouble) = pair(4, 0);
    trouble.set(Trouble::Ends(10));
    assert_eq!(
        fill(&mut feeder, &span(0..16)),
        Err(FeedError::SourceFailed)
    );
    drain(&mut pages);
    has(&pages, &[(0, 10)]);
    let Some(Fault::EndedEarly { frame }) = feeder.fault() else {
        panic!("{:?}", feeder.fault());
    };
    assert_eq!(*frame, Frame::new(10));
}

#[test]
fn a_source_that_panics_is_not_read_again() {
    let (mut feeder, mut pages, trouble) = pair(4, 0);
    trouble.set(Trouble::Panics(0));
    assert_eq!(
        fill(&mut feeder, &span(0..16)),
        Err(FeedError::SourceFailed)
    );
    trouble.set(Trouble::Nothing);
    let Some(Fault::Panicked(message)) = feeder.fault() else {
        panic!("{:?}", feeder.fault());
    };
    assert!(message.contains("bad block"), "{message}");
    assert_eq!(feeder.retry(), Err(SourcePanicked));
    assert_eq!(
        fill(&mut feeder, &span(0..16)),
        Err(FeedError::SourceFailed)
    );
    drain(&mut pages);
    has(&pages, &[]);
    assert_eq!(feeder.buffers(), 0);
}

/// The two sides on two threads: every frame the reader finds is the source's own, however the
/// wanted frames move.
#[test]
fn a_reader_on_another_thread_finds_only_the_sources_samples() {
    let (mut feeder, mut pages, _) = pair(3, 0);
    let done = Arc::new(AtomicBool::new(false));
    let told = done.clone();
    let reader = std::thread::spawn(move || {
        let mut found = 0;
        loop {
            // Read before the drain: the drain that follows has all the feeder sent.
            let last = told.load(Ordering::Acquire);
            drain(&mut pages);
            for n in 0..FRAMES {
                if let Some(sample) = pages.slots().get(1, n) {
                    assert_eq!(sample, value(n, 1), "frame {n}");
                    found += 1;
                }
            }
            // The reading side stays until the feeder is done with it.
            if last {
                assert!(pages.slots().get(0, FRAMES - 1).is_some(), "the last span");
                return found;
            }
            std::thread::yield_now();
        }
    });
    for start in (0..FRAMES - 40).step_by(7) {
        let wanted = span(start..start + 40);
        fill(&mut feeder, &wanted).unwrap();
    }
    let last = span(FRAMES - 8..FRAMES);
    // Each turn gives the reader the processor; the bound ends a test that would hang.
    let mut turns = 0;
    while send_all(&mut feeder, &last).1 == FillProgress::WaitingForReader {
        turns += 1;
        assert!(turns < 10_000_000, "the reader's answers never arrive");
        std::thread::yield_now();
    }
    done.store(true, Ordering::Release);
    assert!(reader.join().unwrap() > 0);
}

#[test]
fn a_feeder_can_move_to_another_thread() {
    fn sent<T: Send>() {}
    sent::<Feeder<f32, MemorySource<f32>>>();
    sent::<Pages<f32>>();
}

/// A page is sent from the step that reads it, before the reading side has it, and no longer once
/// the step that takes its slot has been made.
#[test]
fn sent_says_which_frames_are_in_the_slots_or_on_their_way() {
    let (mut feeder, mut pages, _) = pair(2, 0);
    assert!(!feeder.sent(Samples::ZERO..Samples::new(16)));
    send_all(&mut feeder, &span(0..32));
    assert!(feeder.sent(Samples::ZERO..Samples::new(32)));
    assert!(!feeder.sent(Samples::ZERO..Samples::new(33)));
    drain(&mut pages);
    load_all(&mut feeder, &mut pages, &span(64..96));
    assert!(feeder.sent(Samples::new(64)..Samples::new(96)));
    assert!(!feeder.sent(Samples::ZERO..Samples::new(16)));
}
