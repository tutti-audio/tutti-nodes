//! [`Conversion`], a source written to a sink at the sink's rate.

use std::num::NonZeroUsize;
use std::ops::ControlFlow;

use rubato::{Fft, FixedSync, Resampler};
use tutti_buffers::{ChannelCount, Float, Interleaved, InterleavedMut};
use tutti_units::{Frame, SampleRate, Samples};

use crate::{Cause, ClipSink, ClipSource, ConversionError, ConversionFailure, RunError};

/// The most source frames that one [`Conversion::step`] reads, unless [`Conversion::with_chunk`]
/// says otherwise.
pub const DEFAULT_CHUNK: NonZeroUsize = NonZeroUsize::new(16_384).unwrap();

/// The frames the resampler's FFT block has at the lower of the two rates, at least. Its length
/// sets how near the lower Nyquist frequency the filter stays flat.
const BLOCK_AT_LOWER_RATE: usize = 4_096;

/// The longest FFT block the conversion builds, on either side.
const LONGEST_BLOCK: usize = 1 << 22;

/// The frames read at a time where nothing is resampled.
const COPY_BLOCK: usize = 4_096;

/// The conversion of one source to a sink's sample rate.
///
/// Making a `Conversion` does nothing yet. [`run`](Self::run) converts the whole source, and
/// [`step`](Self::step) converts one part of it at a time.
///
/// # Examples
///
/// A hundredth of a second at 44.1 kHz becomes a hundredth of a second at 48 kHz:
///
/// ```
/// use tutti_buffers::{AudioBuf, ChannelCount};
/// use tutti_nodes_stream::{Conversion, MemorySource};
/// use tutti_units::{SampleRate, Samples};
///
/// let file = AudioBuf::<f32>::from_mono(SampleRate::HZ_44100, &vec![0.0; 441]);
/// let session = AudioBuf::<f32>::new(ChannelCount::MONO, SampleRate::HZ_48000);
/// let conversion = Conversion::<f32, _, _>::new(MemorySource::new(file), session)?;
/// assert_eq!(conversion.length(), Samples::new(480));
/// let converted = conversion.run()?;
/// assert_eq!(converted.frames(), Samples::new(480));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # What is written
///
/// The whole source is read from its first frame. [`length`](Self::length) frames are written: the
/// source's length times the sink's rate over the source's, rounded up.
///
/// The resampler's delay is taken out, so the frame at time `t` of the source is at time `t` of the
/// output. A source already at the sink's rate is copied sample for sample. The output does not
/// depend on the chunk size or on how the source divides its reads.
///
/// # Progress and stopping
///
/// To show progress or let a user give up, call [`step`](Self::step) and compare
/// [`written`](Self::written) with `length`. Dropping the conversion stops it, and the sink keeps a
/// first part of the audio. Lend the sink (`&mut audio`) to keep it through a drop.
///
/// It starts no thread and blocks only in the source and the sink. It allocates, so do not run it
/// on the audio thread. A NaN or an infinity in the source spreads over the resampler's block
/// around it.
///
/// # Algorithm
///
/// The resampler is `rubato`'s synchronous [`Fft`], with its `BlackmanHarris2` anti-aliasing window
/// and a block of at least 4096 frames at the lower rate.
///
/// Measured: a sine up to 0.99 of the lower Nyquist frequency (half the lower sample rate) comes
/// out within 7e-10 of itself in `f64` (amplitude 0.5) and within 1.9e-6 in `f32`. A sine above the
/// new Nyquist frequency is left under -150 dB in `f64` and -130 dB in `f32`. Between 0.99 and
/// Nyquist the filter falls off. Within half a block of either end of the source, the filter also
/// reaches the silence around it.
pub struct Conversion<F: Float + rubato::Sample, S, K> {
    source: S,
    sink: K,
    channels: ChannelCount,
    /// `None` where the two rates are one, and the frames are copied.
    resampler: Option<Fft<F>>,
    /// The rates in lowest terms: `sink / source`.
    up: usize,
    down: usize,
    /// The frames of the source gathered for one block, interleaved.
    input: Vec<F>,
    /// The frames one block of the resampler gives, interleaved; empty where frames are copied.
    output: Vec<F>,
    /// The frames of `input` filled.
    filled: usize,
    /// The first frames of the resampler's output, its delay, still to be dropped.
    trim: usize,
    chunk: NonZeroUsize,
    length: usize,
    read: usize,
    written: usize,
    state: State,
}

/// Where a conversion is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The source has not been taken to its first frame.
    New,
    Reading,
    Done,
    Failed,
}

/// What stopped a step, and whether the sink can still take what came before it.
enum Stop<S, K> {
    Source(S),
    EndedEarly,
    Sink(K),
    OutOfMemory(std::collections::TryReserveError),
}

/// What one read of the source gave.
struct Pulled<S, K> {
    /// The frames that arrived.
    frames: usize,
    /// Why they are fewer than the source states, if the source failed or ended.
    stop: Option<Stop<S, K>>,
}

/// The blocks a conversion between two different rates uses, in frames.
pub(crate) struct Blocks {
    pub(crate) input: usize,
    pub(crate) output: usize,
}

/// The greatest common divisor.
pub(crate) const fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A rate as the whole number of hertz the resampler takes.
pub(crate) fn hertz(rate: SampleRate) -> Option<usize> {
    let hz = rate.get();
    // A rate is positive, so a whole one in range is at least 1.
    (hz.fract() == 0.0 && hz <= f64::from(u32::MAX)).then_some(hz as usize)
}

/// The blocks for a ratio `up / down` in lowest terms: an even multiple of each, so the
/// resampler's delay, half a block, is a whole number of frames on both sides.
pub(crate) fn blocks(up: usize, down: usize) -> Option<Blocks> {
    let times = BLOCK_AT_LOWER_RATE
        .div_ceil(up.min(down))
        .next_multiple_of(2);
    let input = times.checked_mul(down)?;
    let output = times.checked_mul(up)?;
    (input <= LONGEST_BLOCK && output <= LONGEST_BLOCK).then_some(Blocks { input, output })
}

impl<F, S, K> Conversion<F, S, K>
where
    F: Float + rubato::Sample,
    S: ClipSource<F>,
    K: ClipSink<F>,
{
    /// Creates a conversion of `source` to the sample rate of `sink`.
    ///
    /// Nothing is read or written yet.
    ///
    /// # Errors
    ///
    /// Returns [`ConversionError`] if the source has no channels, if the sink's channels are not
    /// the source's, if the resampler cannot convert between the two rates, or if the result is too
    /// long to count.
    ///
    /// # Examples
    ///
    /// See the [type's example](Conversion#examples).
    pub fn new(source: S, sink: K) -> Result<Self, ConversionError> {
        let from = source.spec();
        let to = sink.spec();
        let channels = from.channels.channels();
        if channels.count() == 0 {
            return Err(ConversionError::NoChannels);
        }
        if from.channels != to.channels {
            return Err(ConversionError::Channels {
                source_map: Box::new(from.channels),
                sink_map: Box::new(to.channels),
            });
        }
        let rates = ConversionError::Rates {
            source_rate: from.sample_rate,
            sink_rate: to.sample_rate,
        };
        let frames = source.frames().get();
        let (up, down, resampler, block, delay) = if from.sample_rate == to.sample_rate {
            (
                1,
                1,
                None,
                Blocks {
                    input: COPY_BLOCK,
                    output: 0,
                },
                0,
            )
        } else {
            let (Some(from_hz), Some(to_hz)) = (hertz(from.sample_rate), hertz(to.sample_rate))
            else {
                return Err(rates);
            };
            let common = gcd(from_hz, to_hz);
            let (up, down) = (to_hz / common, from_hz / common);
            let block = blocks(up, down).ok_or_else(|| rates.clone())?;
            // One block on each side, in and out fixed: the FFT block is the chunk. The window
            // is the resampler's default, `BlackmanHarris2`.
            let resampler = Fft::<F>::new_custom(
                from_hz,
                to_hz,
                block.input,
                1,
                channels.count(),
                rubato::WindowFunction::BlackmanHarris2,
                FixedSync::Both,
            )
            .map_err(|_| rates)?;
            let delay = resampler.output_delay();
            (up, down, Some(resampler), block, delay)
        };
        // Both factors fit a `u64`, so the product fits a `u128`.
        let length = (frames as u128 * up as u128).div_ceil(down as u128);
        let length = usize::try_from(length).map_err(|_| ConversionError::TooLong)?;
        Ok(Self {
            source,
            sink,
            channels,
            resampler,
            up,
            down,
            input: vec![F::default(); block.input * channels.count()],
            output: vec![F::default(); block.output * channels.count()],
            filled: 0,
            trim: delay,
            chunk: DEFAULT_CHUNK,
            length,
            read: 0,
            written: 0,
            state: State::New,
        })
    }

    /// Sets the most source frames one [`step`](Self::step) reads.
    ///
    /// A smaller chunk gives more places to show progress or to stop. The output is the same.
    ///
    /// # Examples
    ///
    /// With a chunk of 100 frames, a source of 441 frames takes five steps:
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use std::ops::ControlFlow;
    /// use tutti_buffers::{AudioBuf, ChannelCount};
    /// use tutti_nodes_stream::{Conversion, MemorySource};
    /// use tutti_units::SampleRate;
    ///
    /// let file = AudioBuf::<f32>::from_mono(SampleRate::HZ_44100, &vec![0.0; 441]);
    /// let out = AudioBuf::<f32>::new(ChannelCount::MONO, SampleRate::HZ_48000);
    /// let mut conversion = Conversion::<f32, _, _>::new(MemorySource::new(file), out)?
    ///     .with_chunk(NonZeroUsize::new(100).unwrap());
    ///
    /// let mut steps = 1;
    /// while conversion.step()? == ControlFlow::Continue(()) {
    ///     steps += 1;
    /// }
    /// assert_eq!(steps, 5);
    /// assert_eq!(conversion.written(), conversion.length());
    /// let (_source, converted) = conversion.into_parts();
    /// assert_eq!(converted.frames().get(), 480);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_chunk(mut self, chunk: NonZeroUsize) -> Self {
        self.chunk = chunk;
        self
    }

    /// Returns the frames the sink has when the conversion finishes.
    #[must_use]
    pub const fn length(&self) -> Samples {
        Samples::new(self.length)
    }

    /// Returns the frames the sink has taken so far.
    #[must_use]
    pub const fn written(&self) -> Samples {
        Samples::new(self.written)
    }

    /// Returns how much of the conversion is done, from 0 to 1.
    ///
    /// This is [`written`](Self::written) over [`length`](Self::length), for a progress bar. A
    /// conversion of nothing is done.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use tutti_buffers::{AudioBuf, ChannelCount};
    /// use tutti_nodes_stream::{Conversion, MemorySource};
    /// use tutti_units::SampleRate;
    ///
    /// let file = AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.0; 400]);
    /// let out = AudioBuf::<f32>::new(ChannelCount::MONO, SampleRate::HZ_48000);
    /// let mut conversion = Conversion::<f32, _, _>::new(MemorySource::new(file), out)?
    ///     .with_chunk(NonZeroUsize::new(100).unwrap());
    /// assert_eq!(conversion.progress(), 0.0);
    /// conversion.step()?;
    /// assert_eq!(conversion.progress(), 0.25);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn progress(&self) -> f32 {
        if self.length == 0 {
            1.0
        } else {
            (self.written as f64 / self.length as f64) as f32
        }
    }

    /// Returns the source and the sink.
    ///
    /// See [`with_chunk`](Self::with_chunk) for an example.
    #[must_use]
    pub fn into_parts(self) -> (S, K) {
        (self.source, self.sink)
    }

    /// Converts the whole source and returns the sink.
    ///
    /// # Errors
    ///
    /// Returns [`RunError`] if the source or the sink fails. It carries the sink with what was
    /// written to it.
    ///
    /// # Examples
    ///
    /// A source and a sink of different channel counts are refused before anything is read:
    ///
    /// ```
    /// use tutti_buffers::{AudioBuf, ChannelCount};
    /// use tutti_nodes_stream::{Conversion, ConversionError, MemorySource};
    /// use tutti_units::SampleRate;
    ///
    /// let mono = AudioBuf::<f32>::from_mono(SampleRate::HZ_44100, &[0.0; 4]);
    /// let stereo = AudioBuf::<f32>::new(ChannelCount::STEREO, SampleRate::HZ_48000);
    /// let refused = Conversion::<f32, _, _>::new(MemorySource::new(mono), stereo);
    /// assert!(matches!(refused, Err(ConversionError::Channels { .. })));
    /// ```
    pub fn run(mut self) -> Result<K, RunError<K, S::Error, K::Error>> {
        loop {
            match self.step() {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => return Ok(self.sink),
                Err(failure) => {
                    return Err(RunError {
                        sink: self.sink,
                        failure,
                    });
                }
            }
        }
    }

    /// Reads at most one chunk of the source, and writes what that completes.
    ///
    /// [`ControlFlow::Break`] says the whole conversion is written, and every later call says the
    /// same. The step that reads the source's last frame also writes the resampler's tail.
    ///
    /// # Errors
    ///
    /// Returns [`ConversionFailure`] once. Every later call gives [`Cause::AlreadyFailed`].
    ///
    /// # Examples
    ///
    /// See [`with_chunk`](Self::with_chunk).
    pub fn step(&mut self) -> Result<ControlFlow<()>, ConversionFailure<S::Error, K::Error>> {
        match self.state {
            State::Done => return Ok(ControlFlow::Break(())),
            State::Failed => return Err(self.failure(Cause::AlreadyFailed)),
            State::New | State::Reading => {}
        }
        match self.advance() {
            Ok(()) if self.read == self.frames() => {
                self.state = State::Done;
                Ok(ControlFlow::Break(()))
            }
            Ok(()) => Ok(ControlFlow::Continue(())),
            Err(stop) => {
                self.state = State::Failed;
                let cause = match stop {
                    Stop::Source(error) => Cause::Source(error),
                    Stop::EndedEarly => Cause::SourceEndedEarly,
                    Stop::Sink(error) => Cause::Sink(error),
                    Stop::OutOfMemory(error) => Cause::OutOfMemory(error),
                };
                Err(self.failure(cause))
            }
        }
    }

    fn failure(&self, cause: Cause<S::Error, K::Error>) -> ConversionFailure<S::Error, K::Error> {
        ConversionFailure {
            cause,
            read: Samples::new(self.read),
            written: Samples::new(self.written),
        }
    }

    /// The length the source states.
    fn frames(&self) -> usize {
        self.source.frames().get()
    }

    /// Reads up to a chunk, and writes every block it completes and, at the source's end, the
    /// tail.
    fn advance(&mut self) -> Result<(), Stop<S::Error, K::Error>> {
        if self.state == State::New {
            let length = Samples::new(self.length);
            self.sink.try_reserve(length).map_err(Stop::OutOfMemory)?;
            self.source.seek(Frame::new(0)).map_err(Stop::Source)?;
            self.state = State::Reading;
        }
        let width = self.channels.count();
        let block = self.input.len() / width;
        let frames = self.frames();
        let mut budget = self.chunk.get();
        while budget > 0 && self.read < frames {
            let step_frames = budget.min(block - self.filled).min(frames - self.read);
            let Pulled {
                frames: frames_read,
                stop,
            } = self.pull(step_frames);
            self.filled += frames_read;
            self.read += frames_read;
            budget -= frames_read;
            if let Some(stop) = stop {
                // What came before is converted as though the source ended there. A sink that
                // refuses it too leaves `written` short; the source's error is the cause.
                let _short = self.finish();
                return Err(stop);
            }
            if self.resampler.is_none() || self.filled == block {
                self.convert_block(self.length).map_err(Stop::Sink)?;
            }
        }
        if self.read == frames {
            self.finish().map_err(Stop::Sink)?;
        }
        Ok(())
    }

    /// Reads `frames` frames into the block, after those in it.
    fn pull(&mut self, frames: usize) -> Pulled<S::Error, K::Error> {
        let width = self.channels.count();
        let room = &mut self.input[self.filled * width..(self.filled + frames) * width];
        let room = InterleavedMut::new(room, self.channels)
            .expect("the block is whole frames of the source's width");
        let before = self.source.position();
        match self.source.read(room) {
            Ok(read) if read.get() == 0 => Pulled {
                frames: 0,
                stop: Some(Stop::EndedEarly),
            },
            Ok(read) => Pulled {
                frames: read.get().min(frames),
                stop: None,
            },
            Err(error) => {
                let frames_read = self
                    .source
                    .position()
                    .checked_samples_since(before)
                    .map_or(0, Samples::get);
                Pulled {
                    frames: frames_read.min(frames),
                    stop: Some(Stop::Source(error)),
                }
            }
        }
    }

    /// Writes what is left of the conversion of the frames read: the part block, then silence
    /// through the resampler until its delay has passed out.
    fn finish(&mut self) -> Result<(), K::Error> {
        // At most `length`, since `read` is at most the source's length.
        let end = (self.read as u128 * self.up as u128).div_ceil(self.down as u128) as usize;
        if self.filled > 0 {
            self.convert_block(end)?;
        }
        while self.written < end {
            self.convert_block(end)?;
        }
        Ok(())
    }

    /// Converts the block gathered, with silence after its `filled` frames, and writes what it
    /// gives up to the frame `end` of the conversion.
    fn convert_block(&mut self, end: usize) -> Result<(), K::Error> {
        let width = self.channels.count();
        let filled = std::mem::take(&mut self.filled);
        let (frames, skip) = match &mut self.resampler {
            None => (filled, 0),
            Some(resampler) => {
                self.input[filled * width..].fill(F::default());
                let input = Interleaved::new(&self.input, self.channels)
                    .expect("the block is whole frames of the source's width");
                let mut output = InterleavedMut::new(&mut self.output, self.channels)
                    .expect("the block is whole frames of the source's width");
                let (_, frames) = resampler
                    .process_into_buffer(&input, &mut output, None)
                    .expect("the buffers are one block of the resampler");
                let skip = self.trim.min(frames);
                self.trim -= skip;
                (frames, skip)
            }
        };
        let take = (frames - skip).min(end - self.written);
        if take == 0 {
            return Ok(());
        }
        let given = if self.resampler.is_some() {
            &self.output
        } else {
            &self.input
        };
        let given = Interleaved::new(&given[skip * width..(skip + take) * width], self.channels)
            .expect("the block is whole frames of the source's width");
        self.sink.write(given)?;
        self.written += take;
        Ok(())
    }
}

impl<F: Float + rubato::Sample, S, K> std::fmt::Debug for Conversion<F, S, K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversion")
            .field("length", &self.length)
            .field("read", &self.read)
            .field("written", &self.written)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}
