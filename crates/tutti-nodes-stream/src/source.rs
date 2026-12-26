//! [`ClipSource`], recorded audio read by position.

use tutti_buffers::{Float, InterleavedMut, SignalSpec};
use tutti_units::{Frame, Samples};

/// Recorded audio that is read by position, as frames of `F`.
///
/// A source is a decoder of a file, audio already in memory ([`MemorySource`](crate::MemorySource))
/// or a type of your own. Implement it to play audio from somewhere new.
///
/// A source is read off the audio thread, so a read may block and may allocate.
///
/// # Examples
///
/// Seek to the second frame and read what is left:
///
/// ```
/// use tutti_buffers::{AudioBuf, BufferError, InterleavedMut};
/// use tutti_nodes_stream::{ClipSource, MemorySource};
/// use tutti_units::{Frame, SampleRate, Samples};
///
/// let audio = AudioBuf::from_mono(SampleRate::HZ_48000, &[0.1f32, 0.2, 0.3]);
/// let mut memory = MemorySource::new(audio);
/// let source: &mut dyn ClipSource<f32, Error = BufferError> = &mut memory;
///
/// source.seek(Frame::new(1))?;
/// let mut out = [0.0; 8]; // room for more than is left
/// let read = source.read(InterleavedMut::mono(&mut out))?;
/// assert_eq!(read, Samples::new(2)); // fewer only where the source ends
/// assert_eq!(out[..2], [0.2, 0.3]);
/// assert_eq!(source.position(), Frame::new(3));
/// # Ok::<(), BufferError>(())
/// ```
///
/// # What an implementation must do
///
/// - [`spec`](Self::spec) and [`frames`](Self::frames) never change.
/// - [`read`](Self::read) fills `out` from its first frame, starting at
///   [`position`](Self::position). It writes all of `out`, or fewer frames only where the source
///   ends. At or past the end it writes none.
/// - A read that fails leaves [`position`](Self::position) one past the last frame it wrote, so
///   that the frames before the error are kept.
/// - [`seek`](Self::seek) then [`read`](Self::read) gives the same frames as reading from the
///   start.
pub trait ClipSource<F: Float> {
    /// Why a seek or a read failed.
    type Error: std::error::Error + 'static;

    /// Returns the channels and the sample rate of the audio.
    fn spec(&self) -> SignalSpec;

    /// Returns the length in frames.
    fn frames(&self) -> Samples;

    /// Returns the frame the next read starts at.
    fn position(&self) -> Frame;

    /// Moves the next read to `frame`.
    ///
    /// A frame at or past the end is no error: a read there writes nothing.
    ///
    /// # Errors
    ///
    /// Returns the source's own error if it cannot reach the frame.
    ///
    /// # Examples
    ///
    /// See the [trait's example](ClipSource#examples).
    fn seek(&mut self, frame: Frame) -> Result<(), Self::Error>;

    /// Reads the next frames into `out`, and returns how many frames it wrote.
    ///
    /// `out` has as many channels as [`spec`](Self::spec) says.
    ///
    /// # Errors
    ///
    /// Returns the source's own error. [`position`](Self::position) then says how many frames of
    /// `out` were written before it.
    ///
    /// # Examples
    ///
    /// See the [trait's example](ClipSource#examples).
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
