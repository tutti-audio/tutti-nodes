//! [`WavSink`], a WAV file as the sink of a conversion.

use std::fmt;
use std::io::{Seek, Write};

use tutti_buffers::{Float, Interleaved, SignalSpec};
use tutti_wav::{WavSample, WriteError, Writer};

use crate::ClipSink;

/// A [`ClipSink`] that writes a float WAV file.
///
/// Use it to keep a copy of a recording converted to your program's sample rate. A
/// [`WavSource`](crate::WavSource) of the same float type reads it back frame for frame.
///
/// It writes to any seekable writer, such as a file. The file holds the frames exactly as written
/// and may grow past 4 GiB (the RF64 form of WAV).
///
/// Call [`finish`](Self::finish) when you are done. Until then the header states no frames.
///
/// # Examples
///
/// Write three frames to a WAV file in memory, then read them back:
///
/// ```
/// use std::io::Cursor;
/// use tutti_buffers::{ChannelCount, ChannelMap, Interleaved, InterleavedMut, SignalSpec};
/// use tutti_nodes_stream::{ClipSink, ClipSource, WavSink, WavSource};
/// use tutti_units::{SampleRate, Samples};
///
/// let spec = SignalSpec::new(ChannelMap::MONO, SampleRate::HZ_48000);
/// let mut sink = WavSink::<f32, _>::new(Cursor::new(Vec::new()), spec)?;
/// sink.write(Interleaved::new(&[0.25, 0.5, -0.5], ChannelCount::MONO)?)?;
/// let mut file = sink.finish()?; // now the header states three frames
///
/// file.set_position(0);
/// let mut source = WavSource::<f32, _>::new(file)?;
/// assert_eq!(source.frames(), Samples::new(3));
/// let mut out = [0.0; 3];
/// source.read(InterleavedMut::mono(&mut out))?;
/// assert_eq!(out, [0.25, 0.5, -0.5]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct WavSink<F: WavSample, W> {
    writer: Writer<W, F>,
    spec: SignalSpec,
}

impl<F: WavSample, W> fmt::Debug for WavSink<F, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WavSink")
            .field("spec", &self.spec)
            .finish_non_exhaustive()
    }
}

impl<F: Float + WavSample, W: Write + Seek> WavSink<F, W> {
    /// Starts a file of `spec` in `writer`, which should be empty.
    ///
    /// # Errors
    ///
    /// Returns the encoder's error if a WAV file cannot state `spec` exactly, or if the header
    /// cannot be written.
    ///
    /// # Examples
    ///
    /// See the [type's example](WavSink#examples).
    pub fn new(writer: W, spec: SignalSpec) -> Result<Self, WriteError> {
        Ok(Self {
            writer: Writer::new_rf64(writer, spec)?,
            spec,
        })
    }

    /// Writes the header for what was written, and returns the writer.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be written.
    ///
    /// # Examples
    ///
    /// See the [type's example](WavSink#examples).
    pub fn finish(self) -> Result<W, WriteError> {
        self.writer.finish()
    }
}

impl<F: Float + WavSample, W: Write + Seek> ClipSink<F> for WavSink<F, W> {
    type Error = WriteError;

    fn spec(&self) -> SignalSpec {
        self.spec
    }

    fn write(&mut self, frames: Interleaved<'_, F>) -> Result<(), WriteError> {
        self.writer.encode(frames)
    }
}
