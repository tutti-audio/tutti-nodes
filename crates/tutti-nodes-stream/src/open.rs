//! [`OpenError`], why a file is not opened as a source.

use tutti_buffers::SampleFormat;

/// Why a file was not opened as a [`ClipSource`](crate::ClipSource). `E` is its decoder's error.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OpenError<E: std::error::Error + 'static> {
    /// The decoder refused the file, or could not read it.
    #[error("the file is not opened")]
    Decoder(#[source] E),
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
