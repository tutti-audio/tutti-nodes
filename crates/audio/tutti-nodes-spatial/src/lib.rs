#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-spatial needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod ambisonic_decoder;
mod ambisonic_encoder;
mod ambisonic_rotator;
mod angles;
mod distance;
mod error;
mod fan;
mod fold;
#[cfg(feature = "fft")]
mod hrtf;
mod mid_side;
mod panner;
mod polarity;
mod steer;
mod through;
mod vbap;
mod width;

pub use ambisonic_decoder::{AmbisonicDecoder, Decoding};
pub use ambisonic_encoder::{AmbisonicEncoder, AmbisonicEncoderControls};
pub use ambisonic_rotator::{AmbisonicRotator, AmbisonicRotatorControls};
pub use distance::{Distance, DistanceControls};
pub use error::{DecoderError, SpeakerCount};
pub use fold::Fold;
#[cfg(feature = "fft")]
pub use hrtf::{Hrtf, HrtfControls};
pub use mid_side::{Conversion, MidSide};
pub use panner::{Panner, PannerControls};
pub use polarity::{ChannelOutOfRange, Polarity};
pub use steer::GRID;
pub use vbap::{Vbap, VbapControls};
pub use width::{Width, WidthControls};

pub use tutti_dsp_spatial::{
    AmbisonicFormatError, DistanceDesign, FoldError, FoldLevels, HarmonicsError, PanLaw,
    ReferenceDistance, SpeakerLayout, SpreadAngle,
};
#[cfg(feature = "fft")]
pub use tutti_dsp_spatial::{HrtfError, HrtfMeasurement, HrtfRateMismatch, HrtfSet};
