//! Why a conversion is refused, and why one that started did not finish.

use tutti_buffers::ChannelMap;
use tutti_units::{SampleRate, Samples};

/// Why [`Conversion::new`](crate::Conversion::new) refused a source and a sink. Nothing was
/// read or written.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ConversionError {
    /// The source has no channels, so it has no frames to convert.
    #[error("the source has no channels")]
    NoChannels,
    /// The sink's channels are not the source's. A conversion changes the rate and nothing
    /// else.
    #[error("the source's channels are {source_map:?} and the sink's {sink_map:?}")]
    Channels {
        /// The source's channels.
        source_map: Box<ChannelMap>,
        /// The sink's channels.
        sink_map: Box<ChannelMap>,
    },
    /// The rates differ and the resampler cannot convert between them: one is no whole number
    /// of hertz that fits a `u32`, or their ratio in lowest terms needs a block of more than
    /// 2^22 frames.
    #[error("no conversion from {} Hz to {} Hz", .source_rate.get(), .sink_rate.get())]
    Rates {
        /// The source's rate.
        source_rate: SampleRate,
        /// The sink's rate.
        sink_rate: SampleRate,
    },
    /// The converted length is more frames than a [`Samples`] counts.
    #[error("the converted audio is longer than a frame count holds")]
    TooLong,
}

/// What stopped a conversion.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Cause<S, K> {
    /// The source's seek or read failed.
    #[error("the source failed")]
    Source(#[source] S),
    /// The source gave no frame before the length it states.
    #[error("the source ended before the length it states")]
    SourceEndedEarly,
    /// The sink refused a write.
    #[error("the sink failed")]
    Sink(#[source] K),
    /// A step was asked of a conversion that had failed before.
    #[error("the conversion had already failed")]
    AlreadyFailed,
}

/// A conversion that did not finish: what stopped it, and how far it came.
///
/// Where the source failed or ended early, the sink has the conversion of the `read` frames
/// before that, as though the source ended there: `written` is `read` times the ratio of the
/// rates, rounded up. It is less only where the sink also refused one of those last writes; the
/// cause stays the source's.
#[derive(Debug, thiserror::Error)]
#[error("the conversion stopped after {} frames read and {} written", .read.get(), .written.get())]
pub struct ConversionFailure<S: std::error::Error + 'static, K: std::error::Error + 'static> {
    /// What stopped it.
    #[source]
    pub cause: Cause<S, K>,
    /// The frames read from the source.
    pub read: Samples,
    /// The frames the sink took.
    pub written: Samples,
}

/// What [`Conversion::run`](crate::Conversion::run) gives back where it did not finish: the
/// failure, and the sink with what was written before it.
#[derive(thiserror::Error)]
#[error("{failure}")]
pub struct RunError<T, S: std::error::Error + 'static, K: std::error::Error + 'static> {
    /// The sink the conversion was writing.
    pub sink: T,
    /// What stopped the conversion and how far it came.
    #[source]
    pub failure: ConversionFailure<S, K>,
}

/// The failure alone: the sink is audio, and may be any length.
impl<T, S: std::error::Error + 'static, K: std::error::Error + 'static> std::fmt::Debug
    for RunError<T, S, K>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunError")
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}
