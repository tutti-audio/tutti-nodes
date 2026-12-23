#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod brickwall;
mod compressor;
mod dynamic_eq;
mod envelope_filter;
mod gate;
mod key;
mod leveller;
mod limiter;
mod multiband;
mod transient;
mod upward;

pub use brickwall::{Brickwall, BrickwallControls};
pub use compressor::{Compressor, CompressorControls};
pub use dynamic_eq::{DynamicEq, DynamicEqControls};
pub use envelope_filter::{EnvelopeFilter, EnvelopeFilterControls};
pub use gate::{Expander, ExpanderControls, Gate, GateControls};
pub use key::{Key, KeyFilterControls, KeyFilterKind};
pub use leveller::{Leveller, LevellerControls};
pub use limiter::{Detection, Limiter, LimiterControls};
pub use multiband::{BandControls, Multiband, MultibandControls};
pub use transient::{TransientControls, TransientShaper};
pub use tutti_dsp_dynamics::{
    DynamicMode, FilterResponse, Lookahead, TransientTime, TransientTimes, TransientTimesError,
};
pub use upward::{UpwardCompressor, UpwardControls, UpwardExpander};
