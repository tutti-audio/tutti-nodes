//! A source read at another rate: the same audio as the conversion, wherever it is read from.

use std::cell::Cell;
use std::rc::Rc;

use tutti_buffers::{AudioBuf, ChannelCount, InterleavedMut, SignalSpec};
use tutti_nodes_stream::{ClipSource, MemorySource, Resampled};
use tutti_units::{Frame, Samples};

use crate::support::{convert, mono, rate, sine};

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
    let mut resampled = Resampled::new(source, rate(48_000)).unwrap();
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
fn a_read_after_a_seek_is_bit_for_bit_what_reading_from_the_start_gives() {
    let samples = sine(997.0, 48_000, 40_000);
    let source = MemorySource::new(mono::<f32>(&samples, 48_000));
    let mut resampled = Resampled::new(source, rate(44_100)).unwrap();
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
    let mut resampled = Resampled::new(source, rate(48_000)).unwrap();
    assert_eq!(resampled.frames(), Samples::new(40_000));
    assert_eq!(read(&mut resampled, 512, usize::MAX).len(), 20_000);
    assert_eq!(seeks.get(), 0, "reading through never seeks the source");
}
