//! What a spatial node refuses when it is built.

use core::fmt;
use tutti_buffers::ChannelCount;
use tutti_dsp_spatial::AmbisonicFormatError;

/// The number of channels does not match the number of speakers in the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpeakerCount {
    /// The number of speakers in the layout.
    pub speakers: usize,
    /// The number of channels given.
    pub channels: ChannelCount,
}

impl fmt::Display for SpeakerCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the layout has {} speakers and the map {} channels",
            self.speakers,
            self.channels.count()
        )
    }
}

impl std::error::Error for SpeakerCount {}

/// Why an [`AmbisonicDecoder`](crate::AmbisonicDecoder) could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecoderError {
    /// The format is not ACN order with SN3D or N3D scaling.
    Format(AmbisonicFormatError),
    /// The output channels do not match the speakers of the layout.
    Speakers(SpeakerCount),
}

impl fmt::Display for DecoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(error) => error.fmt(f),
            Self::Speakers(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DecoderError {}

impl From<AmbisonicFormatError> for DecoderError {
    fn from(error: AmbisonicFormatError) -> Self {
        Self::Format(error)
    }
}

impl From<SpeakerCount> for DecoderError {
    fn from(error: SpeakerCount) -> Self {
        Self::Speakers(error)
    }
}
