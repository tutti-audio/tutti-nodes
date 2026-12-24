//! [`ClipSource`], recorded audio read by position.

use tutti_buffers::{Float, InterleavedMut, SignalSpec};
use tutti_units::{Frame, Samples};

/// Recorded audio of a stated length, read by position as frames of `F`.
///
/// A source is a decoder of a file, audio already in memory ([`MemorySource`](crate::MemorySource))
/// or a type of the app's own. It is read off the audio thread: a read may block and may
/// allocate.
///
/// # What an implementation gives
///
/// - [`spec`](Self::spec) and [`frames`](Self::frames) do not change.
/// - [`read`](Self::read) fills `out` from its first frame with the frames from
///   [`position`](Self::position) on, and returns how many it wrote: all of `out`, or fewer
///   only where the source ends. At or past the end it writes none.
/// - A read that fails leaves [`position`](Self::position) one past the last frame it wrote to
///   `out`, so that the frames before the error are kept.
/// - [`seek`](Self::seek) then [`read`](Self::read) gives the frames that reading from the start
///   gives at those positions.
pub trait ClipSource<F: Float> {
    /// Why a seek or a read failed.
    type Error: std::error::Error + 'static;

    /// The channels and the sample rate of the audio.
    fn spec(&self) -> SignalSpec;

    /// The length in frames.
    fn frames(&self) -> Samples;

    /// The frame the next read starts at.
    fn position(&self) -> Frame;

    /// Moves the next read to `frame`. A frame at or past the end is no error: a read there
    /// writes nothing.
    ///
    /// # Errors
    ///
    /// The source's own, where it cannot reach the frame.
    fn seek(&mut self, frame: Frame) -> Result<(), Self::Error>;

    /// Reads the next frames into `out`, which is as wide as [`spec`](Self::spec) says, and
    /// returns how many were written.
    ///
    /// # Errors
    ///
    /// The source's own; [`position`](Self::position) then says how many frames of `out` were
    /// written before it.
    fn read(&mut self, out: InterleavedMut<'_, F>) -> Result<Samples, Self::Error>;
}

/// A source lent to whatever takes one, so that the caller keeps it.
impl<F: Float, T: ClipSource<F> + ?Sized> ClipSource<F> for &mut T {
    type Error = T::Error;

    fn spec(&self) -> SignalSpec {
        (**self).spec()
    }

    fn frames(&self) -> Samples {
        (**self).frames()
    }

    fn position(&self) -> Frame {
        (**self).position()
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Self::Error> {
        (**self).seek(frame)
    }

    fn read(&mut self, out: InterleavedMut<'_, F>) -> Result<Samples, Self::Error> {
        (**self).read(out)
    }
}
