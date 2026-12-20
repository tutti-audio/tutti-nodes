#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod fan;
mod mid_side;
mod panner;
mod polarity;
mod steer;
mod through;
mod width;

pub use mid_side::{Conversion, MidSide};
pub use panner::{Panner, PannerControls};
pub use polarity::{ChannelOutOfRange, Polarity};
pub use steer::GRID;
pub use width::{Width, WidthControls};

pub use tutti_dsp_spatial::PanLaw;
