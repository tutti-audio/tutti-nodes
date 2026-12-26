//! [`MemorySource`], a source over audio in memory.

use std::sync::Arc;

use tutti_buffers::{AudioBuf, BufferError, Float, InterleavedMut, IntoFloat, Sample, SignalSpec};
use tutti_units::{Frame, Samples};

use crate::ClipSource;

/// A [`ClipSource`] over audio in memory.
///
/// It shares the audio, so a clone does not copy it. Use it for audio short enough to keep in
/// memory, or to stand in for a file in a test.
///
/// It reads its own sample type, and reads `i16`, `I24` and `i32` audio as floats by full scale
/// ([`IntoFloat`]). A read fails only if `out` has another number of channels than the audio.
///
/// # Examples
///
/// A 16-bit recording is read as floats:
///
/// ```
/// use tutti_buffers::{AudioBuf, BufferError, InterleavedMut};
/// use tutti_nodes_stream::{ClipSource, MemorySource};
/// use tutti_units::{Frame, SampleRate, Samples};
///
/// let audio = AudioBuf::from_mono(SampleRate::HZ_48000, &[0i16, 16_384, -32_768]);
/// let mut source = MemorySource::new(audio);
/// // An integer source can be read as either float, so say which.
/// let source: &mut dyn ClipSource<f32, Error = BufferError> = &mut source;
/// source.seek(Frame::new(1))?;
/// let mut out = [0.0f32; 4];
/// let read = source.read(InterleavedMut::mono(&mut out))?;
/// assert_eq!(read, Samples::new(2));
/// assert_eq!(out[..2], [0.5, -1.0]); // 16 384 is half of full scale
/// # Ok::<(), BufferError>(())
/// ```
#[derive(Clone, Debug)]
pub struct MemorySource<S: Sample = f32> {
    audio: Arc<AudioBuf<S>>,
    position: Frame,
}

impl<S: Sample> MemorySource<S> {
    /// Creates a source over `audio`, at its first frame.
    ///
    /// It takes an [`AudioBuf`] or an [`Arc`] of one. See the
    /// [type's example](MemorySource#examples).
    #[must_use]
    pub fn new(audio: impl Into<Arc<AudioBuf<S>>>) -> Self {
        Self {
            audio: audio.into(),
            position: Frame::new(0),
        }
    }

    /// Returns the audio the source reads.
    #[must_use]
    pub const fn audio(&self) -> &Arc<AudioBuf<S>> {
        &self.audio
    }
}

impl<F: Float, S: IntoFloat<F>> ClipSource<F> for MemorySource<S> {
    type Error = BufferError;

    fn spec(&self) -> SignalSpec {
        self.audio.spec()
    }

    fn frames(&self) -> Samples {
        self.audio.frames()
    }

    fn position(&self) -> Frame {
        self.position
    }

    fn seek(&mut self, frame: Frame) -> Result<(), BufferError> {
        self.position = frame;
        Ok(())
    }

    fn read(&mut self, mut out: InterleavedMut<'_, F>) -> Result<Samples, BufferError> {
        let channels = self.audio.channels();
        if out.channels() != channels {
            return Err(BufferError::WidthMismatch {
                src: channels,
                dst: out.channels(),
            });
        }
        let length = self.audio.frames().get();
        let start = usize::try_from(self.position.get()).map_or(length, |at| at.min(length));
        let read = out.frames().get().min(length - start);
        let planes = self.audio.as_planes();
        for channel in 0..channels.count() {
            let plane = &planes.plane(channel)[start..start + read];
            for (frame, sample) in out.iter_mut().zip(plane) {
                frame[channel] = sample.into_float();
            }
        }
        let read = Samples::new(read);
        self.position += read;
        Ok(read)
    }
}
