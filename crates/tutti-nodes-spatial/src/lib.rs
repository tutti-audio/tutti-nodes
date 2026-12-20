#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod angles;
mod distance;
mod error;
mod fan;
mod mid_side;
mod panner;
mod polarity;
mod steer;
mod through;
mod vbap;
mod width;

pub use distance::{Distance, DistanceControls};
pub use error::{DecoderError, SpeakerCount, VbapError};
pub use mid_side::{Conversion, MidSide};
pub use panner::{Panner, PannerControls};
pub use polarity::{ChannelOutOfRange, Polarity};
pub use steer::GRID;
pub use vbap::{Vbap, VbapControls};
pub use width::{Width, WidthControls};

pub use tutti_dsp_spatial::{
    DistanceDesign, PanLaw, ReferenceDistance, SpeakerLayout, UncoveredDirection,
};
