//! [`FlacSource`], a source over a FLAC file.

use std::io::{Read, Seek};

use tutti_buffers::{Float, I24, InterleavedMut, Sample, SampleFormat, SignalSpec};
use tutti_flac::{DecodeError, Decoder};
use tutti_units::{Frame, Samples};

use crate::pcm::{CHUNK, converted};
use crate::{ClipSource, OpenError};

/// A [`ClipSource`] over a FLAC file in any seekable reader, such as a file. Its integer samples
/// are read by full scale, as either float.
///
/// A file whose metadata states no length is refused. A truncated file states one, so it is read
/// up to the fault, where [`read`](ClipSource::read) fails.
pub struct FlacSource<R> {
    decoder: Decoder<R>,
    frames: Samples,
    scratch: Scratch,
}

/// What the source reads; not where its decoder is in the file.
impl<R> std::fmt::Debug for FlacSource<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlacSource")
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

/// Where the file's samples are decoded before they are converted.
enum Scratch {
    I8(Box<[i8]>),
    I16(Box<[i16]>),
    I24(Box<[I24]>),
    I32(Box<[i32]>),
}

impl Scratch {
    fn of<R: Read + Seek>(decoder: &Decoder<R>) -> Option<Self> {
        let length = CHUNK * decoder.spec().channels.channels().count();
        match decoder.sample_format() {
            SampleFormat::I8 => Some(Self::I8(scratch(length))),
            SampleFormat::I16 => Some(Self::I16(scratch(length))),
            SampleFormat::I24 => Some(Self::I24(scratch(length))),
            SampleFormat::I32 => Some(Self::I32(scratch(length))),
            _ => None,
        }
    }
}

fn scratch<S: Sample>(length: usize) -> Box<[S]> {
    vec![S::SILENCE; length].into_boxed_slice()
}

impl<R: Read + Seek> FlacSource<R> {
    /// Opens the FLAC file in `reader`, at its first frame.
    ///
    /// # Errors
    ///
    /// [`OpenError`]: the decoder's refusal of the file, or a file that states no length.
    pub fn new(reader: R) -> Result<Self, OpenError<DecodeError>> {
        let decoder = Decoder::new(reader).map_err(OpenError::Decoder)?;
        Self::over(decoder)
    }

    fn over(decoder: Decoder<R>) -> Result<Self, OpenError<DecodeError>> {
        let frames = decoder.frames().ok_or(OpenError::NoLength)?;
        let found = decoder.sample_format();
        let scratch = Scratch::of(&decoder).ok_or(OpenError::Format { found })?;
        Ok(Self {
            decoder,
            frames: Samples::saturating_from(frames.get()),
            scratch,
        })
    }

    /// Another source of the same file, which reads from `reader` and starts at the first frame,
    /// without reading the metadata again.
    ///
    /// # Errors
    ///
    /// [`OpenError::Decoder`] where `reader` holds another file or cannot be read.
    pub fn with_reader<T: Read + Seek>(
        &self,
        reader: T,
    ) -> Result<FlacSource<T>, OpenError<DecodeError>> {
        let decoder = self
            .decoder
            .with_reader(reader)
            .map_err(OpenError::Decoder)?;
        FlacSource::over(decoder)
    }
}

/// One block of the file's own samples: the frames written, and why fewer were.
fn step<S: Sample, R: Read + Seek>(
    decoder: &mut Decoder<R>,
    block: InterleavedMut<'_, S>,
) -> (usize, Result<(), DecodeError>) {
    let start = decoder.position().get();
    let result = decoder.decode(block);
    // At most the block's frames.
    let written = (decoder.position().get() - start) as usize;
    (written, result.map(drop))
}

impl<F: Float, R: Read + Seek> ClipSource<F> for FlacSource<R> {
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

    fn read(&mut self, out: InterleavedMut<'_, F>) -> Result<Samples, DecodeError> {
        let decoder = &mut self.decoder;
        match &mut self.scratch {
            Scratch::I8(scratch) => converted(scratch, out, |block| step(decoder, block)),
            Scratch::I16(scratch) => converted(scratch, out, |block| step(decoder, block)),
            Scratch::I24(scratch) => converted(scratch, out, |block| step(decoder, block)),
            Scratch::I32(scratch) => converted(scratch, out, |block| step(decoder, block)),
        }
    }
}
