//! [`FlacSource`], a source over a FLAC file.

use std::io::{Read, Seek};

use tutti_buffers::{Float, I24, InterleavedMut, Sample, SampleFormat, SignalSpec};
use tutti_flac::{DecodeError, Decoder};
use tutti_units::{Frame, Samples};

use crate::open::refuse_later_parts;
use crate::pcm::{CHUNK, converted, scratch};
use crate::{ClipSource, OpenError};

/// A [`ClipSource`] over a FLAC file.
///
/// It reads from any seekable reader, such as a file. Its integer samples are read by full scale,
/// as either float.
///
/// # Examples
///
/// Open a file, and a second reader of the same file:
///
/// ```no_run
/// use std::fs::File;
/// use std::io::BufReader;
/// use tutti_nodes_stream::{ClipSource, FlacSource};
///
/// fn open(path: &str) -> Result<(), Box<dyn std::error::Error>> {
///     let source = FlacSource::new(BufReader::new(File::open(path)?))?;
///     // Reads the same file without reading its metadata again.
///     let second = source.with_reader(BufReader::new(File::open(path)?))?;
///     assert_eq!(ClipSource::<f32>::frames(&second), ClipSource::<f32>::frames(&source));
///     Ok(())
/// }
/// ```
///
/// # Length and faults
///
/// A file whose metadata states no length is refused. A truncated file still states one, so it is
/// read up to the fault, where [`read`](ClipSource::read) fails.
///
/// The source is the frames that the file's STREAMINFO block states. What follows them is not
/// looked at. So a second FLAC file appended to this one, which RFC 9639 does not allow, is left
/// out.
///
/// The sample format and the number of channels of a source do not change. In a file where they do,
/// a read that reaches the change fails with [`DecodeError::PartEnd`].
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
    fn for_file<R: Read + Seek>(decoder: &Decoder<R>) -> Option<Self> {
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

impl<R: Read + Seek> FlacSource<R> {
    /// Opens the FLAC file in `reader`, at its first frame.
    ///
    /// A file with a later part is refused. Finding one takes a seek past the stated length and a
    /// read of one frame there. For ten minutes of stereo at 44.1 kHz from the page cache that is
    /// about 0.35 ms, which is nearly all that an open takes.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Decoder`] if the decoder refuses or cannot read the file,
    /// [`OpenError::NoLength`] if it states no length, and [`OpenError::LaterParts`] if another
    /// part follows the first.
    ///
    /// # Examples
    ///
    /// See the [type's example](FlacSource#examples).
    pub fn new(reader: R) -> Result<Self, OpenError<DecodeError>> {
        let decoder = Decoder::new(reader).map_err(OpenError::Decoder)?;
        let mut source = Self::over(decoder)?;
        refuse_later_parts(&mut source, |error| matches!(error, DecodeError::PartEnd))?;
        Ok(source)
    }

    // The trait's methods that are alike for both floats are here too, so that a call of one
    // does not have to say which float.

    /// Returns the channels and the sample rate of the audio, as [`ClipSource::spec`] does.
    #[must_use]
    pub fn spec(&self) -> SignalSpec {
        self.decoder.spec()
    }

    /// Returns the length in frames, as [`ClipSource::frames`] does.
    #[must_use]
    pub fn frames(&self) -> Samples {
        self.frames
    }

    /// Returns the frame the next read starts at, as [`ClipSource::position`] does.
    #[must_use]
    pub fn position(&self) -> Frame {
        self.decoder.position()
    }

    /// Moves the next read to `frame`, as [`ClipSource::seek`] does.
    ///
    /// # Errors
    ///
    /// Returns the decoder's error if it cannot read the file.
    pub fn seek(&mut self, frame: Frame) -> Result<(), DecodeError> {
        self.decoder.seek(frame)
    }

    fn over(decoder: Decoder<R>) -> Result<Self, OpenError<DecodeError>> {
        let frames = decoder.frames().ok_or(OpenError::NoLength)?;
        let found = decoder.sample_format();
        let scratch = Scratch::for_file(&decoder).ok_or(OpenError::Format { found })?;
        Ok(Self {
            decoder,
            frames: Samples::saturating_from(frames.get()),
            scratch,
        })
    }

    /// Creates another source of the same file, which reads from `reader`, at the first frame.
    ///
    /// The metadata is not read again.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Decoder`] if `reader` holds another file or cannot be read.
    ///
    /// # Examples
    ///
    /// See the [type's example](FlacSource#examples).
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
        Self::spec(self)
    }

    fn frames(&self) -> Samples {
        Self::frames(self)
    }

    fn position(&self) -> Frame {
        Self::position(self)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), DecodeError> {
        Self::seek(self, frame)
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
