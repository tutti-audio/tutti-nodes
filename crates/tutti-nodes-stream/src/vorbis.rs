//! [`VorbisSource`], a source over an Ogg Vorbis file.

use std::io::{Read, Seek};

use tutti_buffers::{InterleavedMut, SignalSpec};
use tutti_units::{Frame, Samples};
use tutti_vorbis::{DecodeError, Decoder};

use crate::open::refuse_later_parts;
use crate::{ClipSource, OpenError};

/// A [`ClipSource`] of `f32` over an Ogg Vorbis file in any seekable reader, such as a file. The
/// decoder computes in `f32`, so it is no source of `f64`.
///
/// Opening it reads through the file to index it. A truncated or damaged file, which states no
/// length, is refused.
pub struct VorbisSource<R> {
    decoder: Decoder<R>,
    frames: Samples,
}

/// What the source reads; not where its decoder is in the file.
impl<R> std::fmt::Debug for VorbisSource<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VorbisSource")
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> VorbisSource<R> {
    /// Opens the Ogg Vorbis file in `reader`, at its first frame.
    ///
    /// A file with a later part is refused, which takes a seek past the stated length and a read of
    /// one frame there. For ten minutes of stereo at 44.1 kHz from the page cache that is about
    /// 0.5 ms of the 3 ms an open takes.
    ///
    /// # Errors
    ///
    /// [`OpenError`]: the decoder's refusal of the file, a file that states no length, or
    /// [`OpenError::LaterParts`] where another part follows the first.
    pub fn new(reader: R) -> Result<Self, OpenError<DecodeError>> {
        let mut source = Self::over(Decoder::new(reader).map_err(OpenError::Decoder)?)?;
        refuse_later_parts(&mut source, |error| matches!(error, DecodeError::PartEnd))?;
        Ok(source)
    }

    fn over(decoder: Decoder<R>) -> Result<Self, OpenError<DecodeError>> {
        let frames = decoder.frames().ok_or(OpenError::NoLength)?;
        Ok(Self {
            decoder,
            frames: Samples::saturating_from(frames.get()),
        })
    }

    /// Another source of the same file, which reads from `reader` and starts at the first frame,
    /// without indexing the file again.
    ///
    /// # Errors
    ///
    /// [`OpenError::Decoder`] where `reader` holds another file or cannot be read.
    pub fn with_reader<T: Read + Seek>(
        &self,
        reader: T,
    ) -> Result<VorbisSource<T>, OpenError<DecodeError>> {
        let decoder = self
            .decoder
            .with_reader(reader)
            .map_err(OpenError::Decoder)?;
        VorbisSource::over(decoder)
    }
}

impl<R: Read + Seek> ClipSource<f32> for VorbisSource<R> {
    type Error = DecodeError;

    fn spec(&self) -> SignalSpec {
        self.decoder.spec()
    }

    fn frames(&self) -> Samples {
        self.frames
    }

    fn position(&self) -> Frame {
        self.decoder.position()
    }

    fn seek(&mut self, frame: Frame) -> Result<(), DecodeError> {
        self.decoder.seek(frame)
    }

    fn read(&mut self, out: InterleavedMut<'_, f32>) -> Result<Samples, DecodeError> {
        self.decoder.decode(out)
    }
}
