//! [`Mp3Source`], a source over an MP3 file.

use std::io::{Read, Seek};

use tutti_buffers::{Float, InterleavedMut, SignalSpec};
use tutti_mp3::{DecodeError, Decoder};
use tutti_units::{Frame, Samples};

use crate::open::refuse_later_parts;
use crate::pcm::read_f32_decoder;
use crate::{ClipSource, OpenError};

/// A [`ClipSource`] of `f32` or `f64` over an MP3 file.
///
/// It reads from any seekable reader, such as a file. The decoder computes in `f32`: a source of
/// `f64` gives the same values, widened.
///
/// # Examples
///
/// Open a file, and a second reader of the same file:
///
/// ```no_run
/// use std::fs::File;
/// use std::io::BufReader;
/// use tutti_nodes_stream::{ClipSource, Mp3Source};
///
/// fn open(path: &str) -> Result<(), Box<dyn std::error::Error>> {
///     let source = Mp3Source::new(BufReader::new(File::open(path)?))?;
///     // Reads the same file and shares its index.
///     let second = source.with_reader(BufReader::new(File::open(path)?))?;
///     assert_eq!(second.frames(), source.frames());
///     Ok(())
/// }
/// ```
///
/// # Memory
///
/// Opening a file reads through it to build an index. The file is not kept in memory: it is read
/// again, in blocks of 32 KiB, as it is decoded.
///
/// What grows with its length is the index: 8 bytes for each MP3 frame of 1152 samples (576 at the
/// lower sample rates), about 1.1 MB an hour at 44.1 kHz. A source made by
/// [`with_reader`](Self::with_reader) shares it.
///
/// A truncated or damaged file, which states no length, is refused.
pub struct Mp3Source<R> {
    decoder: Decoder<R>,
    frames: Samples,
    /// What an `f64` read decodes into: empty until the first one.
    scratch: Box<[f32]>,
}

/// What the source reads; not where its decoder is in the file.
impl<R> std::fmt::Debug for Mp3Source<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mp3Source")
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Mp3Source<R> {
    /// Opens the MP3 file in `reader`, at its first frame.
    ///
    /// A file with a later part is refused. Finding one takes a seek past the stated length and a
    /// read of one frame there. For ten minutes of stereo at 44.1 kHz from the page cache that is
    /// about 0.2 ms of the 0.8 ms an open takes.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Decoder`] if the decoder refuses or cannot read the file,
    /// [`OpenError::NoLength`] if it states no length, and [`OpenError::LaterParts`] if another
    /// part follows the first.
    ///
    /// # Examples
    ///
    /// See the [type's example](Mp3Source#examples).
    pub fn new(reader: R) -> Result<Self, OpenError<DecodeError>> {
        let mut source = Self::over(Decoder::new(reader).map_err(OpenError::Decoder)?)?;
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
        Ok(Self {
            decoder,
            frames: Samples::saturating_from(frames.get()),
            scratch: Box::default(),
        })
    }

    /// Creates another source of the same file, which reads from `reader`, at the first frame.
    ///
    /// The file is not indexed again.
    ///
    /// # Errors
    ///
    /// Returns [`OpenError::Decoder`] if `reader` holds another file or cannot be read.
    ///
    /// # Examples
    ///
    /// See the [type's example](Mp3Source#examples).
    pub fn with_reader<T: Read + Seek>(
        &self,
        reader: T,
    ) -> Result<Mp3Source<T>, OpenError<DecodeError>> {
        let decoder = self
            .decoder
            .with_reader(reader)
            .map_err(OpenError::Decoder)?;
        Mp3Source::over(decoder)
    }
}

impl<F: Float, R: Read + Seek> ClipSource<F> for Mp3Source<R> {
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
        let channels = self.decoder.spec().channels.channels().count();
        read_f32_decoder(
            &mut self.decoder,
            &mut self.scratch,
            channels,
            out,
            Decoder::position,
            Decoder::decode,
        )
    }
}
