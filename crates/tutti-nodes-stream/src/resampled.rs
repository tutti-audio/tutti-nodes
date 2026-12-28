use std::fmt;

use rubato::{Fft, FixedSync, Resampler};
use tutti_buffers::{ChannelCount, Float, Interleaved, InterleavedMut, SignalSpec};
use tutti_units::{Frame, SampleRate, Samples};

use crate::convert::{Blocks, blocks, gcd, hertz};
use crate::{ClipSource, ConversionError};

/// A [`ClipSource`] read at another sample rate than its own, such as a file at 44.1 kHz in a
/// session at 48 kHz.
///
/// It is a source like any other: its [`spec`](ClipSource::spec) has the new rate, its frames are
/// counted at that rate, and it can be seeked to any of them. A read after a seek gives the same
/// samples, bit for bit, as reading there from the start. To convert a whole file once instead, use
/// [`Conversion`](crate::Conversion), which gives the same audio.
///
/// A frame `n` of it is at the same time as frame `n` times the old rate over the new one of the
/// source, so it adds no delay.
///
/// The clip node of `tutti-nodes-clip` wraps a streamed source in this by itself.
///
/// # Examples
///
/// ```
/// use tutti_buffers::{AudioBuf, ChannelCount, InterleavedMut};
/// use tutti_nodes_stream::{ClipSource, MemorySource, ResampledSource};
/// use tutti_units::{Frame, SampleRate, Samples};
///
/// let audio = AudioBuf::<f32>::from_mono(SampleRate::HZ_44100, &[0.0; 44_100]);
/// let mut source = ResampledSource::new(MemorySource::new(audio), SampleRate::HZ_48000)?;
/// assert_eq!(source.spec().sample_rate, SampleRate::HZ_48000);
/// assert_eq!(source.frames(), Samples::new(48_000));
///
/// source.seek(Frame::new(47_000))?;
/// let mut block = vec![0.0; 2_000];
/// let read = source.read(InterleavedMut::new(&mut block, ChannelCount::MONO)?)?;
/// assert_eq!(read, Samples::new(1_000));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ResampledSource<F: Float + rubato::Sample, S> {
    source: S,
    rate: SampleRate,
    position: Frame,
    /// `None` if the source has the rate already.
    converter: Option<Converter<F>>,
}

struct Converter<F: Float + rubato::Sample> {
    resampler: Fft<F>,
    channels: ChannelCount,
    up: usize,
    down: usize,
    input: Box<[F]>,
    output: Box<[F]>,
    /// The frames of one block of the source, and of the converted audio.
    block_sizes: Blocks,
    resampler_delay: usize,
    /// The block that `output` holds.
    cached_block: Option<usize>,
    /// The block that the resampler's state leads into.
    next_block: Option<usize>,
    /// The frames there are, where the source ended before the length it states.
    early_end_frames: Option<usize>,
}

impl<F: Float + rubato::Sample, S: ClipSource<F>> ResampledSource<F, S> {
    /// Creates a source that reads `source` at `rate`.
    ///
    /// # Errors
    ///
    /// Returns [`ConversionError::NoChannels`] for a source without channels,
    /// [`ConversionError::Rates`] for two rates there is no conversion between, as they must be
    /// whole numbers of hertz in a ratio of moderate size, and [`ConversionError::TooLong`] if the
    /// converted audio is longer than a frame count holds.
    pub fn new(source: S, rate: SampleRate) -> Result<Self, ConversionError> {
        let spec = source.spec();
        let channels = spec.channels.channels();
        if channels.count() == 0 {
            return Err(ConversionError::NoChannels);
        }
        let refused = || ConversionError::Rates {
            source_rate: spec.sample_rate,
            sink_rate: rate,
        };
        let converter = if spec.sample_rate == rate {
            None
        } else {
            let (Some(from), Some(to)) = (hertz(spec.sample_rate), hertz(rate)) else {
                return Err(refused());
            };
            let common = gcd(from, to);
            let (up, down) = (to / common, from / common);
            let block = blocks(up, down).ok_or_else(refused)?;
            let resampler = Fft::<F>::new_custom(
                from,
                to,
                block.input,
                1,
                channels.count(),
                rubato::WindowFunction::BlackmanHarris2,
                FixedSync::Both,
            )
            .map_err(|_| refused())?;
            let length = (source.frames().get() as u128 * up as u128).div_ceil(down as u128);
            if usize::try_from(length).is_err() {
                return Err(ConversionError::TooLong);
            }
            Some(Converter {
                resampler_delay: resampler.output_delay(),
                resampler,
                channels,
                up,
                down,
                input: vec![F::default(); block.input * channels.count()].into(),
                output: vec![F::default(); block.output * channels.count()].into(),
                block_sizes: block,
                cached_block: None,
                next_block: None,
                early_end_frames: None,
            })
        };
        Ok(Self {
            source,
            rate,
            position: Frame::ZERO,
            converter,
        })
    }

    /// Returns the source that is read.
    #[must_use]
    pub fn get_ref(&self) -> &S {
        &self.source
    }

    /// Returns the source that is read, such as to close its file after a failure.
    ///
    /// What has been converted of it is kept, so [`seek`](ClipSource::seek) this one after a
    /// change that moves the source's audio.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::AudioBuf;
    /// use tutti_nodes_stream::{ClipSource, MemorySource, ResampledSource};
    /// use tutti_units::{Frame, SampleRate};
    ///
    /// let memory = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.0f32; 8]));
    /// let mut source = ResampledSource::<f32, _>::new(memory, SampleRate::HZ_48000)?;
    /// ClipSource::<f32>::seek(source.get_mut(), Frame::new(4))?;
    /// assert_eq!(ClipSource::<f32>::position(&source), Frame::new(4));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// Returns the source, at whatever position the last read left it.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.source
    }
}

impl<F: Float + rubato::Sample> Converter<F> {
    /// The frames that `source_frames` frames of the source become.
    fn converted_frames(&self, source_frames: usize) -> usize {
        let frames = (source_frames as u128 * self.up as u128).div_ceil(self.down as u128);
        usize::try_from(frames).unwrap_or(usize::MAX)
    }

    /// Puts block `index` of the source through the resampler into `output`.
    fn resample_block<S: ClipSource<F>>(
        &mut self,
        source: &mut S,
        index: usize,
    ) -> Result<(), S::Error> {
        let width = self.channels.count();
        let length = source.frames().get();
        let start = index.saturating_mul(self.block_sizes.input);
        let requested_frames = self.block_sizes.input.min(length.saturating_sub(start));
        if requested_frames > 0 && source.position() != Frame::new(start as u64) {
            source.seek(Frame::new(start as u64))?;
        }
        let mut frames_read = 0;
        while frames_read < requested_frames {
            let room = InterleavedMut::new(
                &mut self.input[frames_read * width..requested_frames * width],
                self.channels,
            )
            .expect("the block is whole frames of the source's width");
            let read = source.read(room)?.get().min(requested_frames - frames_read);
            if read == 0 {
                // The block after the one the source ended in starts past the end and reads
                // nothing: the least of the two is the end.
                let end = self.converted_frames(start + frames_read);
                self.early_end_frames =
                    Some(self.early_end_frames.map_or(end, |least| least.min(end)));
                break;
            }
            frames_read += read;
        }
        self.input[frames_read * width..].fill(F::default());
        let input = Interleaved::new(&self.input, self.channels)
            .expect("the block is whole frames of the source's width");
        let mut output = InterleavedMut::new(&mut self.output, self.channels)
            .expect("the block is whole frames of the source's width");
        self.resampler
            .process_into_buffer(&input, &mut output, None)
            .expect("the buffers are one block of the resampler");
        Ok(())
    }

    /// Makes `output` hold block `index` of what comes out of the resampler.
    fn load_output_block<S: ClipSource<F>>(
        &mut self,
        source: &mut S,
        index: usize,
    ) -> Result<(), S::Error> {
        if self.cached_block == Some(index) {
            return Ok(());
        }
        self.cached_block = None;
        // A block sounds into the next one, so after a jump the one before goes through first.
        if self.next_block.take() != Some(index) {
            self.resampler.reset();
            if index > 0 {
                self.resample_block(source, index - 1)?;
            }
        }
        self.resample_block(source, index)?;
        self.cached_block = Some(index);
        self.next_block = Some(index + 1);
        Ok(())
    }
}

impl<F: Float + rubato::Sample, S: ClipSource<F>> ClipSource<F> for ResampledSource<F, S> {
    type Error = S::Error;

    fn spec(&self) -> SignalSpec {
        SignalSpec {
            sample_rate: self.rate,
            ..self.source.spec()
        }
    }

    fn frames(&self) -> Samples {
        match &self.converter {
            Some(converter) => Samples::new(converter.converted_frames(self.source.frames().get())),
            None => self.source.frames(),
        }
    }

    fn position(&self) -> Frame {
        match self.converter {
            Some(_) => self.position,
            None => self.source.position(),
        }
    }

    fn seek(&mut self, frame: Frame) -> Result<(), S::Error> {
        let Some(converter) = &mut self.converter else {
            return self.source.seek(frame);
        };
        // The source is moved by the read that needs it. A source that ended early is tried again,
        // and the block kept from it, silence past the end, goes with what was known of it.
        if converter.early_end_frames.take().is_some() {
            converter.cached_block = None;
            converter.next_block = None;
        }
        self.position = frame;
        Ok(())
    }

    fn read(&mut self, mut out: InterleavedMut<'_, F>) -> Result<Samples, S::Error> {
        let length = self.frames().get();
        let channels = self.source.spec().channels.channels();
        let Some(converter) = &mut self.converter else {
            return self.source.read(out);
        };
        if out.channels() != channels {
            // The source says what is wrong with such a view, in its own error.
            return self.source.read(out);
        }
        let width = channels.count();
        let start = usize::try_from(self.position.get()).map_or(length, |at| at.min(length));
        let frames_to_read = out.frames().get().min(length - start);
        let mut done = 0;
        while done < frames_to_read {
            let at = start + done + converter.resampler_delay;
            let index = at / converter.block_sizes.output;
            if let Err(error) = converter.load_output_block(&mut self.source, index) {
                // The frames already in `out` count, as `ClipSource::read` promises.
                self.position = Frame::new((start + done) as u64);
                return Err(error);
            }
            let available = converter.early_end_frames.unwrap_or(length);
            let offset = at % converter.block_sizes.output;
            let take = (converter.block_sizes.output - offset)
                .min(frames_to_read - done)
                .min(available.saturating_sub(start + done));
            if take == 0 {
                break;
            }
            let from = &converter.output[offset * width..(offset + take) * width];
            for (frame, samples) in out.iter_mut().skip(done).zip(from.chunks_exact(width)) {
                for (channel, &sample) in samples.iter().enumerate() {
                    frame[channel] = sample;
                }
            }
            done += take;
        }
        self.position = Frame::new((start + done) as u64);
        Ok(Samples::new(done))
    }
}

impl<F: Float + rubato::Sample, S: fmt::Debug> fmt::Debug for ResampledSource<F, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resampled")
            .field("source", &self.source)
            .field("rate", &self.rate)
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}
