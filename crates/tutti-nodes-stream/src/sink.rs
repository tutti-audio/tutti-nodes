//! [`ClipSink`], where converted audio goes.

use std::collections::TryReserveError;
use tutti_buffers::{AudioBuf, BufferError, Float, Interleaved, SignalSpec};
use tutti_units::Samples;

/// The place a [`Conversion`](crate::Conversion) writes converted audio to.
///
/// A sink states the channels and the sample rate it takes, and takes frames in order. An
/// [`AudioBuf`] is a sink in memory, and `WavSink` (feature `wav`) is one over a file.
///
/// An [`AudioBuf`] is appended to. A conversion makes room in it for all of
/// [`length`](crate::Conversion::length) before it reads.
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

    /// Makes room for `frames` more frames, before they are written.
    ///
    /// A [`Conversion`](crate::Conversion) calls this once, with its whole length, so that a file
    /// too large for the memory is an error rather than the end of the process. A sink in memory
    /// takes the room here. The default does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`TryReserveError`] if the room cannot be had.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{AudioBuf, ChannelCount};
    /// use tutti_nodes_stream::ClipSink;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let mut sink = AudioBuf::<f32>::new(ChannelCount::STEREO, SampleRate::HZ_48000);
    /// assert!(ClipSink::try_reserve(&mut sink, Samples::new(usize::MAX / 2)).is_err());
    /// ```
    fn try_reserve(&mut self, frames: Samples) -> Result<(), TryReserveError> {
        let _ = frames;
        Ok(())
    }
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

    fn try_reserve(&mut self, frames: Samples) -> Result<(), TryReserveError> {
        AudioBuf::try_reserve(self, frames)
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

    fn try_reserve(&mut self, frames: Samples) -> Result<(), TryReserveError> {
        (**self).try_reserve(frames)
    }
}
