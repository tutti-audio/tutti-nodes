//! [`OpenError`], why a file is not opened as a source.

#[cfg(any(feature = "flac", feature = "mp3", feature = "vorbis"))]
use tutti_buffers::InterleavedMut;
use tutti_buffers::SampleFormat;
#[cfg(any(feature = "flac", feature = "mp3", feature = "vorbis"))]
use tutti_units::Frame;

/// The reason a file is not opened as a [`ClipSource`](crate::ClipSource).
///
/// `E` is the error type of the file's decoder.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OpenError<E: std::error::Error + 'static> {
    /// The decoder refused the file, or could not read it.
    #[error("the file is not opened")]
    Decoder(#[source] E),
    /// Another part follows the first: a file appended to this one, or the next stream of an
    /// Ogg file. A source states one length and reads any place of it, and such a chain gives
    /// neither unless all of it is read, so it is not opened.
    ///
    /// To play it, decode each part with the format crate's `Decoder::next_part`, and give each
    /// to a [`MemorySource`](crate::MemorySource) of its own or write them to files of their
    /// own.
    #[cfg(any(feature = "flac", feature = "mp3", feature = "vorbis"))]
    #[error("another part follows the first")]
    LaterParts,
    /// The file states no length: it is truncated, or was not finished. A source states one.
    #[error("the file states no length")]
    NoLength,
    /// The file's samples are not read as this source's float: a float file of the other width
    /// is not converted.
    #[error("the file holds {found:?} samples, which this source does not read")]
    Format {
        /// The sample format of the file.
        found: SampleFormat,
    },
}

/// Refuses a source whose decoder goes on past the length it states: reads one frame there,
/// and goes back to frame 0. A part that ends is told from another error by `is_part_end`.
#[cfg(any(feature = "flac", feature = "mp3", feature = "vorbis"))]
pub(crate) fn refuse_later_parts<S: crate::ClipSource<f32>>(
    source: &mut S,
    is_part_end: fn(&S::Error) -> bool,
) -> Result<(), OpenError<S::Error>> {
    let channels = source.spec().channels.channels();
    let mut samples = vec![0.0; channels.count()];
    let frame = InterleavedMut::new(&mut samples, channels).expect("one frame of the width");
    source
        .seek(Frame::new(source.frames().get() as u64))
        .map_err(OpenError::Decoder)?;
    match source.read(frame) {
        Ok(_) => source.seek(Frame::new(0)).map_err(OpenError::Decoder),
        Err(error) if is_part_end(&error) => Err(OpenError::LaterParts),
        Err(error) => Err(OpenError::Decoder(error)),
    }
}
