//! [`WavSink`], a WAV file as the sink of a conversion.

use std::fmt;
use std::io::{Seek, Write};

use tutti_buffers::{Float, Interleaved, SignalSpec};
use tutti_wav::{WavSample, WriteError, Writer};

use crate::ClipSink;

/// A [`ClipSink`] over a float WAV file in any seekable writer, such as a file: where the copy
/// of a file converted to the session's rate is written, to be streamed by a
/// [`WavSource`](crate::WavSource) of the same float.
///
/// The file holds the frames exactly as written. It may grow past 4 GiB (RF64). Call
/// [`finish`](Self::finish) once the conversion is done: until then the header states no frames.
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
    /// The encoder's: a `spec` a WAV file does not state exactly, or a header that cannot be
    /// written.
    pub fn new(writer: W, spec: SignalSpec) -> Result<Self, WriteError> {
        Ok(Self {
            writer: Writer::new_rf64(writer, spec)?,
            spec,
        })
    }

    /// Writes the header of what was written and gives the writer back.
    ///
    /// # Errors
    ///
    /// The file cannot be written.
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
