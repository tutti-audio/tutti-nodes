//! [`WavSource`], a source over a WAV file.

use std::io::{Read, Seek};
use std::marker::PhantomData;

use tutti_buffers::{Float, I24, InterleavedMut, Sample, SampleFormat, SignalSpec};
use tutti_units::{Frame, Samples};
use tutti_wav::{ReadError, Reader, WavSample};

use crate::pcm::{CHUNK, converted, scratch};
use crate::{ClipSource, OpenError};

/// A [`ClipSource`] of `F` over a WAV file.
///
/// It reads from any seekable reader, such as a file. Integer samples are read by full scale, and
/// `F` floats as they are.
///
/// A file of the other float width is refused when it is opened. So is one that states no length,
/// such as a truncated file.
///
/// For an example that writes a WAV file and reads it back, see
/// [`WavSink`](crate::WavSink#examples).
///
/// # Examples
///
/// Open a file, and a second reader of the same file for a bounce (an export to a file):
///
/// ```no_run
/// use std::fs::File;
/// use std::io::BufReader;
/// use tutti_nodes_stream::{ClipSource, WavSource};
///
/// fn open(path: &str) -> Result<(), Box<dyn std::error::Error>> {
///     let source = WavSource::<f32, _>::new(BufReader::new(File::open(path)?))?;
///     println!("{:?} frames", source.frames());
///     // Reads the same file without reading its header again.
///     let second = source.with_reader(BufReader::new(File::open(path)?))?;
///     assert_eq!(second.frames(), source.frames());
///     Ok(())
/// }
/// ```
pub struct WavSource<F, R> {
    reader: Reader<R>,
    frames: Samples,
    scratch: Scratch,
    float: PhantomData<fn() -> F>,
}

/// What the source reads; not where its decoder is in the file.
impl<F, R> std::fmt::Debug for WavSource<F, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WavSource")
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

/// Where the file's samples are decoded before they are converted.
enum Scratch {
    /// The file's samples are `F`, so they are decoded into the caller's view.
    Direct,
    U8(Box<[u8]>),
    I16(Box<[i16]>),
    I24(Box<[I24]>),
    I32(Box<[i32]>),
}

impl<F: Float + WavSample, R: Read + Seek> WavSource<F, R> {
    /// Opens the WAV file in `reader`, at its first frame.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Decoder`] if the decoder refuses or cannot read the file,
    /// [`OpenError::NoLength`] if it states no length, and [`OpenError::Format`] if its samples
    /// cannot be read as `F`.
    ///
    /// # Examples
    ///
    /// See the [type's example](WavSource#examples).
    pub fn new(reader: R) -> Result<Self, OpenError<ReadError>> {
        let reader = Reader::new(reader).map_err(OpenError::Decoder)?;
        let frames = reader.frames().ok_or(OpenError::NoLength)?;
        let format = reader.sample_format();
        let length = CHUNK * reader.spec().channels.channels().count();
        let scratch = match format {
            SampleFormat::U8 => Scratch::U8(scratch(length)),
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

    /// Creates another source of the same file, which reads from `reader`, at the first frame.
    ///
    /// The header is not read again.
    ///
    /// # Errors
    ///
    /// Returns the decoder's error if `reader` holds another file or cannot be read.
    ///
    /// # Examples
    ///
    /// See the [type's example](WavSource#examples).
    pub fn with_reader<T: Read + Seek>(&self, reader: T) -> Result<WavSource<F, T>, ReadError> {
        let reader = self.reader.with_reader(reader)?;
        let length = CHUNK * reader.spec().channels.channels().count();
        let scratch = match self.scratch {
            Scratch::Direct => Scratch::Direct,
            Scratch::U8(_) => Scratch::U8(scratch(length)),
            Scratch::I16(_) => Scratch::I16(scratch(length)),
            Scratch::I24(_) => Scratch::I24(scratch(length)),
            Scratch::I32(_) => Scratch::I32(scratch(length)),
        };
        Ok(WavSource {
            reader,
            frames: self.frames,
            scratch,
            float: PhantomData,
        })
    }
}

/// One block of the file's own samples: the frames written, and why fewer were.
fn step<S: WavSample, R: Read + Seek>(
    reader: &mut Reader<R>,
    block: InterleavedMut<'_, S>,
) -> (usize, Result<(), ReadError>) {
    let start = reader.position().get();
    let result = reader.decode(block);
    // At most the block's frames.
    let written = (reader.position().get() - start) as usize;
    (written, result.map(drop))
}

impl<F: Float + WavSample, R: Read + Seek> ClipSource<F> for WavSource<F, R> {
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
            Scratch::U8(scratch) => converted(scratch, out, |block| step(reader, block)),
            Scratch::I16(scratch) => converted(scratch, out, |block| step(reader, block)),
            Scratch::I24(scratch) => converted(scratch, out, |block| step(reader, block)),
            Scratch::I32(scratch) => converted(scratch, out, |block| step(reader, block)),
        }
    }
}
