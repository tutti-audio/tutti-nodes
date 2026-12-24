//! A source and a sink of the tests' own, the signals they carry and the runs over them.

use std::f64::consts::TAU;
use std::num::NonZeroUsize;

use tutti_buffers::{
    AudioBuf, ChannelCount, ChannelMap, Float, Interleaved, InterleavedMut, SignalSpec,
};
use tutti_nodes_stream::{ClipSink, ClipSource, Conversion, MemorySource, Resamplable};
use tutti_units::{Frame, SampleRate, Samples};

pub(crate) fn rate(hz: u32) -> SampleRate {
    SampleRate::from_hz(hz).expect("a rate")
}

/// The peak of the sines.
pub(crate) const AMPLITUDE: f64 = 0.5;

/// Frame `n` of a sine of `hz` sampled at `sample_rate`, from phase 0 at frame 0.
pub(crate) fn sine_at(hz: f64, sample_rate: u32, n: usize) -> f64 {
    AMPLITUDE * (TAU * hz * n as f64 / f64::from(sample_rate)).sin()
}

pub(crate) fn sine(hz: f64, sample_rate: u32, frames: usize) -> Vec<f64> {
    (0..frames).map(|n| sine_at(hz, sample_rate, n)).collect()
}

/// `x` as an `F`, rounded for an `f32`.
pub(crate) fn lit<F: Float>(x: f64) -> F {
    F::from_design(x)
}

pub(crate) fn mono<F: Float>(samples: &[f64], sample_rate: u32) -> AudioBuf<F> {
    let samples: Vec<F> = samples.iter().map(|&x| lit(x)).collect();
    AudioBuf::from_mono(rate(sample_rate), &samples)
}

pub(crate) fn empty_sink<F: Float>(sample_rate: u32) -> AudioBuf<F> {
    AudioBuf::new(ChannelCount::MONO, rate(sample_rate))
}

pub(crate) fn plane<F: Float>(audio: &AudioBuf<F>, channel: usize) -> Vec<f64> {
    let planes = audio.as_planes();
    planes
        .plane(channel)
        .iter()
        .map(|&x| x.convert_to::<f64>())
        .collect()
}

/// `samples` at `from`, converted to `to` in `F`.
pub(crate) fn convert<F: Resamplable>(samples: &[f64], from: u32, to: u32) -> Vec<f64> {
    let source = MemorySource::new(mono::<F>(samples, from));
    let conversion = Conversion::<F, _, _>::new(source, empty_sink(to)).expect("a conversion");
    plane(&conversion.run().expect("the conversion runs"), 0)
}

pub(crate) fn chunk(frames: usize) -> NonZeroUsize {
    NonZeroUsize::new(frames).expect("a chunk")
}

/// Why [`Script`] failed.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Broken {
    #[error("the read broke")]
    Read,
    #[error("the seek broke")]
    Seek,
}

/// A mono source that states `frames` frames and divides, breaks or ends its reads as told.
#[derive(Debug)]
pub(crate) struct Script<F> {
    pub(crate) samples: Vec<F>,
    pub(crate) spec: SignalSpec,
    pub(crate) frames: usize,
    pub(crate) position: usize,
    /// The most frames one read writes.
    pub(crate) per_read: usize,
    /// The frame a read that reaches it fails at, having written the frames before it.
    pub(crate) breaks_at: Option<usize>,
    pub(crate) seek_breaks: bool,
    /// The most frames any read was asked for.
    pub(crate) most_asked: usize,
}

impl<F: Float> Script<F> {
    pub(crate) fn new(samples: &[f64], sample_rate: u32) -> Self {
        Self {
            samples: samples.iter().map(|&x| lit(x)).collect(),
            spec: SignalSpec::new(ChannelMap::MONO, rate(sample_rate)),
            frames: samples.len(),
            position: 0,
            per_read: usize::MAX,
            breaks_at: None,
            seek_breaks: false,
            most_asked: 0,
        }
    }
}

impl<F: Float> ClipSource<F> for Script<F> {
    type Error = Broken;

    fn spec(&self) -> SignalSpec {
        self.spec
    }

    fn frames(&self) -> Samples {
        Samples::new(self.frames)
    }

    fn position(&self) -> Frame {
        Frame::new(self.position as u64)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Broken> {
        if self.seek_breaks {
            return Err(Broken::Seek);
        }
        self.position = usize::try_from(frame.get()).expect("a frame of a test");
        Ok(())
    }

    fn read(&mut self, mut out: InterleavedMut<'_, F>) -> Result<Samples, Broken> {
        self.most_asked = self.most_asked.max(out.frames().get());
        let end = self.breaks_at.unwrap_or(self.samples.len());
        let left = end.min(self.samples.len()).saturating_sub(self.position);
        let read = out.frames().get().min(self.per_read).min(left);
        out.samples_mut()[..read]
            .copy_from_slice(&self.samples[self.position..self.position + read]);
        self.position += read;
        // A read that reaches the broken frame with room left fails there.
        if self.breaks_at == Some(self.position) && read < out.frames().get().min(self.per_read) {
            return Err(Broken::Read);
        }
        Ok(Samples::new(read))
    }
}

/// A sink that takes `room` writes and refuses the next.
#[derive(Debug)]
pub(crate) struct Refusing {
    pub(crate) spec: SignalSpec,
    pub(crate) room: usize,
    pub(crate) writes: usize,
    pub(crate) frames: usize,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the sink is full")]
pub(crate) struct Full;

impl Refusing {
    pub(crate) fn new(sample_rate: u32, room: usize) -> Self {
        Self {
            spec: SignalSpec::new(ChannelMap::MONO, rate(sample_rate)),
            room,
            writes: 0,
            frames: 0,
        }
    }
}

impl<F: Float> ClipSink<F> for Refusing {
    type Error = Full;

    fn spec(&self) -> SignalSpec {
        self.spec
    }

    fn write(&mut self, frames: Interleaved<'_, F>) -> Result<(), Full> {
        if self.writes == self.room {
            return Err(Full);
        }
        self.writes += 1;
        self.frames += frames.frames().get();
        Ok(())
    }
}
