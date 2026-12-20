//! What a spatial node refuses when it is built.

use core::fmt;
use tutti_buffers::ChannelCount;
use tutti_dsp_spatial::{AmbisonicFormatError, UncoveredDirection};

/// A speaker map whose width is not the number of speakers of the layout it is built with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeakerCount {
    /// The speakers of the layout.
    pub speakers: usize,
    /// The channels of the map.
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

/// Why a [`Vbap`](crate::Vbap) was not built.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum VbapError {
    /// The output map is not as wide as the layout has speakers.
    Speakers(SpeakerCount),
    /// No pair or triplet of the layout contains the starting direction.
    Uncovered(UncoveredDirection),
}

impl fmt::Display for VbapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Speakers(error) => error.fmt(f),
            Self::Uncovered(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for VbapError {}

/// Why an [`AmbisonicDecoder`](crate::AmbisonicDecoder) was not built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecoderError {
    /// The format is not ACN order with SN3D or N3D scaling.
    Format(AmbisonicFormatError),
    /// The output map is not as wide as the layout has speakers.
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
