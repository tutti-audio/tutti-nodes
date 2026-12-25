//! [`AiffSource`], a source over a AIFF file.

use std::io::{Read, Seek};
use std::marker::PhantomData;

use tutti_aiff::{AiffSample, ReadError, Reader};
use tutti_buffers::{Float, I24, InterleavedMut, Sample, SampleFormat, SignalSpec};
use tutti_units::{Frame, Samples};

use crate::pcm::{CHUNK, converted};
use crate::{ClipSource, OpenError};

/// A [`ClipSource`] of `F` over an AIFF file in any seekable reader, such as a file.
///
/// Integer samples are read by full scale, `F` floats as they are. A file of the other float
/// width is refused when it is opened, as is one that states no length (a truncated file).
pub struct AiffSource<F, R> {
    reader: Reader<R>,
    frames: Samples,
    scratch: Scratch,
    float: PhantomData<fn() -> F>,
}

/// What the source reads; not where its decoder is in the file.
impl<F, R> std::fmt::Debug for AiffSource<F, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiffSource")
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

/// Where the file's samples are decoded before they are converted.
enum Scratch {
    /// The file's samples are `F`, so they are decoded into the caller's view.
    Direct,
    I8(Box<[i8]>),
    I16(Box<[i16]>),
    I24(Box<[I24]>),
    I32(Box<[i32]>),
}

impl<F: Float + AiffSample, R: Read + Seek> AiffSource<F, R> {
    /// Opens the AIFF file in `reader`, at its first frame.
    ///
    /// # Errors
    ///
    /// [`OpenError`]: the decoder's refusal of the file, a file that states no length, or one of
    /// samples that are not read as `F`.
    pub fn new(reader: R) -> Result<Self, OpenError<ReadError>> {
        let reader = Reader::new(reader).map_err(OpenError::Decoder)?;
        let frames = reader.frames().ok_or(OpenError::NoLength)?;
        let format = reader.sample_format();
        let length = CHUNK * reader.spec().channels.channels().count();
        let scratch = match format {
            SampleFormat::I8 => Scratch::I8(scratch(length)),
            SampleFormat::I16 => Scratch::I16(scratch(length)),
            SampleFormat::I24 => Scratch::I24(scratch(length)),
            SampleFormat::I32 => Scratch::I32(scratch(length)),
            found if found == <F as Sample>::FORMAT => Scratch::Direct,
            found => return Err(OpenError::Format { found }),
        };
        Ok(Self {
            reader,
            frames: Samples::saturating_from(frames.get()),
            scratch,
            float: PhantomData,
        })
    }

    /// Another source of the same file, which reads from `reader` and starts at the first frame,
    /// without reading the header again.
    ///
    /// # Errors
    ///
    /// The decoder's, where `reader` holds another file or cannot be read.
    pub fn with_reader<T: Read + Seek>(&self, reader: T) -> Result<AiffSource<F, T>, ReadError> {
        let reader = self.reader.with_reader(reader)?;
        let length = CHUNK * reader.spec().channels.channels().count();
        let scratch = match self.scratch {
            Scratch::Direct => Scratch::Direct,
            Scratch::I8(_) => Scratch::I8(scratch(length)),
            Scratch::I16(_) => Scratch::I16(scratch(length)),
            Scratch::I24(_) => Scratch::I24(scratch(length)),
            Scratch::I32(_) => Scratch::I32(scratch(length)),
        };
        Ok(AiffSource {
            reader,
            frames: self.frames,
            scratch,
            float: PhantomData,
        })
    }
}

fn scratch<S: Sample>(length: usize) -> Box<[S]> {
    vec![S::SILENCE; length].into_boxed_slice()
}

/// One block of the file's own samples: the frames written, and why fewer were.
fn step<S: AiffSample, R: Read + Seek>(
    reader: &mut Reader<R>,
    block: InterleavedMut<'_, S>,
) -> (usize, Result<(), ReadError>) {
    let start = reader.position().get();
    let result = reader.decode(block);
    // At most the block's frames.
    let written = (reader.position().get() - start) as usize;
    (written, result.map(drop))
}

impl<F: Float + AiffSample, R: Read + Seek> ClipSource<F> for AiffSource<F, R> {
    type Error = ReadError;

    fn spec(&self) -> SignalSpec {
        self.reader.spec()
    }

    fn frames(&self) -> Samples {
        self.frames
    }

    fn position(&self) -> Frame {
        self.reader.position()
    }

    fn seek(&mut self, frame: Frame) -> Result<(), ReadError> {
        self.reader.seek(frame)
    }

    fn read(&mut self, out: InterleavedMut<'_, F>) -> Result<Samples, ReadError> {
        let reader = &mut self.reader;
        match &mut self.scratch {
            Scratch::Direct => reader.decode(out),
            Scratch::I8(scratch) => converted(scratch, out, |block| step(reader, block)),
            Scratch::I16(scratch) => converted(scratch, out, |block| step(reader, block)),
            Scratch::I24(scratch) => converted(scratch, out, |block| step(reader, block)),
            Scratch::I32(scratch) => converted(scratch, out, |block| step(reader, block)),
        }
    }
}
