#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod brickwall;
mod compressor;
mod gate;
mod key;
mod limiter;
mod upward;

pub use brickwall::{Brickwall, BrickwallControls};
pub use compressor::{Compressor, CompressorControls};
pub use gate::{Expander, ExpanderControls, Gate, GateControls};
pub use key::Key;
pub use limiter::{Detection, Limiter, LimiterControls};
pub use tutti_dsp_dynamics::Lookahead;
pub use upward::{UpwardCompressor, UpwardControls, UpwardExpander};
