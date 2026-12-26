//! [`ClipSink`], where converted audio goes.

use tutti_buffers::{AudioBuf, BufferError, Float, Interleaved, SignalSpec};

/// The place a [`Conversion`](crate::Conversion) writes converted audio to.
///
/// A sink states the channels and the sample rate it takes, and takes frames in order. An
/// [`AudioBuf`] is a sink in memory, and `WavSink` (feature `wav`) is one over a file.
///
/// An [`AudioBuf`] is appended to, so you may reserve
/// [`Conversion::length`](crate::Conversion::length) frames in it first.
///
/// # Examples
///
/// Append two frames to a buffer in memory:
///
/// ```
/// use tutti_buffers::{AudioBuf, ChannelCount, Interleaved};
/// use tutti_nodes_stream::ClipSink;
/// use tutti_units::{SampleRate, Samples};
///
/// let mut sink = AudioBuf::<f32>::new(ChannelCount::MONO, SampleRate::HZ_48000);
/// ClipSink::write(&mut sink, Interleaved::new(&[0.1, 0.2], ChannelCount::MONO)?)?;
/// assert_eq!(sink.frames(), Samples::new(2));
/// # Ok::<(), tutti_buffers::BufferError>(())
/// ```
pub trait ClipSink<F: Float> {
    /// Why a write failed.
    type Error: std::error::Error + 'static;

    /// Returns the channels and the sample rate of what is written.
    fn spec(&self) -> SignalSpec;

    /// Appends `frames`, which have as many channels as [`spec`](Self::spec) says.
    ///
    /// # Errors
    ///
    /// Returns the sink's own error.
    ///
    /// # Examples
    ///
    /// See the [trait's example](ClipSink#examples).
    fn write(&mut self, frames: Interleaved<'_, F>) -> Result<(), Self::Error>;
}

/// The sink in memory.
impl<F: Float> ClipSink<F> for AudioBuf<F> {
    type Error = BufferError;

    fn spec(&self) -> SignalSpec {
        AudioBuf::spec(self)
    }

    fn write(&mut self, frames: Interleaved<'_, F>) -> Result<(), BufferError> {
        self.append(frames)
    }
}

/// A sink lent to whatever takes one, so that the caller keeps it.
impl<F: Float, T: ClipSink<F> + ?Sized> ClipSink<F> for &mut T {
    type Error = T::Error;

    fn spec(&self) -> SignalSpec {
        (**self).spec()
    }

    fn write(&mut self, frames: Interleaved<'_, F>) -> Result<(), Self::Error> {
        (**self).write(frames)
    }
}
