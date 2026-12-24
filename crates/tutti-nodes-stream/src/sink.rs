//! [`ClipSink`], where converted audio goes.

use tutti_buffers::{AudioBuf, BufferError, Float, Interleaved, SignalSpec};

/// Where a [`Conversion`](crate::Conversion) writes: it states the channels and the rate it
/// takes, and takes frames in order.
///
/// An [`AudioBuf`] is the sink in memory. It is appended to, so it may be reserved for
/// [`Conversion::length`](crate::Conversion::length) frames first.
pub trait ClipSink<F: Float> {
    /// Why a write failed.
    type Error: std::error::Error + 'static;

    /// The channels and the sample rate of what is written.
    fn spec(&self) -> SignalSpec;

    /// Appends `frames`, which are as wide as [`spec`](Self::spec) says.
    ///
    /// # Errors
    ///
    /// The sink's own.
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
