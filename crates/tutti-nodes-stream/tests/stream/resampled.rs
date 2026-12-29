//! A source read at another rate: the same audio as the conversion, wherever it is read from.

use std::cell::Cell;
use std::rc::Rc;

use tutti_buffers::{AudioBuf, ChannelCount, InterleavedMut, SignalSpec};
use tutti_nodes_stream::{ClipSource, MemorySource, ResampledSource};
use tutti_units::{Frame, Samples};

use crate::support::{Script, convert, mono, rate, sine};

/// `frames` frames from where the source is, in reads of `block`.
fn read<S: ClipSource<f32>>(source: &mut S, block: usize, frames: usize) -> Vec<f32>
where
    S::Error: std::fmt::Debug,
{
    let mut all = Vec::new();
    let mut buffer = vec![-1.0; block];
    while all.len() < frames {
        let room = block.min(frames - all.len());
        let out = InterleavedMut::new(&mut buffer[..room], ChannelCount::MONO).unwrap();
        let got = source.read(out).unwrap().get();
        if got == 0 {
            break;
        }
        all.extend_from_slice(&buffer[..got]);
    }
    all
}

#[test]
fn reading_it_through_gives_what_a_conversion_of_the_whole_source_gives() {
    let samples = sine(440.0, 44_100, 30_000);
    let converted = convert::<f32>(&samples, 44_100, 48_000);
    let source = MemorySource::new(mono::<f32>(&samples, 44_100));
    let mut resampled = ResampledSource::new(source, rate(48_000)).unwrap();
    assert_eq!(resampled.frames().get(), converted.len());
    assert_eq!(resampled.spec().sample_rate, rate(48_000));
    let all: Vec<f64> = read(&mut resampled, 1_000, usize::MAX)
        .into_iter()
        .map(f64::from)
        .collect();
    assert_eq!(all, converted);
    assert_eq!(resampled.position(), Frame::new(converted.len() as u64));
}

#[test]
fn a_sample_that_is_no_number_or_too_large_does_not_end_the_reading() {
    for bad in [f64::NAN, f64::INFINITY, f64::from(f32::MAX)] {
        let mut samples = sine(440.0, 44_100, 30_000);
        samples[15_000] = bad;
        let source = MemorySource::new(mono::<f32>(&samples, 44_100));
        let mut resampled = ResampledSource::new(source, rate(48_000)).unwrap();
        let all = read(&mut resampled, 1_000, usize::MAX);
        assert_eq!(all.len(), resampled.frames().get(), "{bad}");
        assert!(all.last().is_some_and(|last| last.is_finite()), "{bad}");
    }
}

#[test]
fn a_read_after_a_seek_is_bit_for_bit_what_reading_from_the_start_gives() {
    let samples = sine(997.0, 48_000, 40_000);
    let source = MemorySource::new(mono::<f32>(&samples, 48_000));
    let mut resampled = ResampledSource::new(source, rate(44_100)).unwrap();
    let all = read(&mut resampled, 4_096, usize::MAX);
    // Backward, forward, into the middle of a block, onto its first frame and to the end.
    for at in [20_000, 0, 1, 8_000, 3_675, 36_700, 100] {
        resampled.seek(Frame::new(at)).unwrap();
        let at = at as usize;
        let got = read(&mut resampled, 333, 5_000);
        assert_eq!(got, all[at..(at + 5_000).min(all.len())], "from frame {at}");
    }
    resampled.seek(Frame::new(all.len() as u64 + 5)).unwrap();
    assert_eq!(read(&mut resampled, 64, 64), []);
}

/// A memory source that states `stated` frames and ends at the length of its audio, and counts the
/// seeks.
struct Short {
    inner: MemorySource,
    stated: usize,
    seeks: Rc<Cell<usize>>,
}

impl ClipSource<f32> for Short {
    type Error = tutti_buffers::BufferError;

    fn spec(&self) -> SignalSpec {
        ClipSource::<f32>::spec(&self.inner)
    }

    fn frames(&self) -> Samples {
        Samples::new(self.stated)
    }

    fn position(&self) -> Frame {
        ClipSource::<f32>::position(&self.inner)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Self::Error> {
        self.seeks.set(self.seeks.get() + 1);
        ClipSource::<f32>::seek(&mut self.inner, frame)
    }

    fn read(&mut self, out: InterleavedMut<'_, f32>) -> Result<Samples, Self::Error> {
        self.inner.read(out)
    }
}

#[test]
fn a_source_that_ends_early_ends_the_read_there_and_reading_through_never_seeks_it() {
    let audio = AudioBuf::<f32>::from_mono(rate(24_000), &[0.25; 10_000]);
    let seeks = Rc::new(Cell::new(0));
    let source = Short {
        inner: MemorySource::new(audio),
        stated: 20_000,
        seeks: Rc::clone(&seeks),
    };
    let mut resampled = ResampledSource::new(source, rate(48_000)).unwrap();
    assert_eq!(resampled.frames(), Samples::new(40_000));
    assert_eq!(read(&mut resampled, 512, usize::MAX).len(), 20_000);
    assert_eq!(seeks.get(), 0, "reading through never seeks the source");
}

/// The numbers of a linear congruential generator, from a seed.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound.max(1)
    }
}

#[test]
fn a_source_that_ends_early_reads_like_one_of_its_real_length_wherever_it_is_read_from() {
    const RATES: [(u32, u32); 5] = [
        (24_000, 48_000),
        (48_000, 24_000),
        (44_100, 48_000),
        (48_000, 44_100),
        (8_000, 48_000),
    ];
    let mut random = Random(1);
    for case in 0..300 {
        let (from, to) = RATES[random.below(RATES.len())];
        let held = 1 + random.below(20_000);
        let stated = held + random.below(40_000);
        let samples = sine(997.0, from, held);
        let whole = MemorySource::new(mono::<f32>(&samples, from));
        let mut whole = ResampledSource::new(whole, rate(to)).unwrap();
        let truth = read(&mut whole, 4_096, usize::MAX);
        let source = Short {
            inner: MemorySource::new(mono::<f32>(&samples, from)),
            stated,
            seeks: Rc::default(),
        };
        let mut short = ResampledSource::new(source, rate(to)).unwrap();
        let block = 1 + random.below(10_000);
        let mut at = 0;
        for step in 0..12 {
            if step > 0 && random.below(3) == 0 {
                // Near the real end, on either side, or anywhere.
                at = match random.below(3) {
                    0 => truth.len().saturating_sub(random.below(3_000)),
                    1 => truth.len() + random.below(9_000),
                    _ => random.below(truth.len() + 1),
                };
                short.seek(Frame::new(at as u64)).unwrap();
            }
            let got = read(&mut short, block, block);
            let expected = &truth[at.min(truth.len())..(at + block).min(truth.len())];
            assert!(
                got == expected,
                "case {case} step {step}: {from} to {to}, holds {held} of {stated}, \
                 {block} frames from {at}: got {}, expected {}",
                got.len(),
                expected.len()
            );
            at += got.len();
        }
    }
}

#[test]
fn a_source_error_leaves_the_position_after_the_frames_written() {
    let samples = sine(440.0, 44_100, 40_000);
    let mut source = Script::new(&samples, 44_100);
    source.breaks_at = Some(20_000);
    let mut resampled = ResampledSource::new(source, rate(48_000)).unwrap();
    let mut buffer = vec![-1.0f32; 30_000];
    let out = InterleavedMut::new(&mut buffer, ChannelCount::MONO).unwrap();
    assert!(resampled.read(out).is_err());
    let written = buffer.iter().position(|&x| x == -1.0).unwrap();
    assert!(written > 10_000, "{written}");
    assert_eq!(resampled.position(), Frame::new(written as u64));
}
