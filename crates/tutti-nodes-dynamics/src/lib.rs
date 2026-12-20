#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod compressor;
mod gate;
mod key;
mod upward;

pub use compressor::{Compressor, CompressorControls};
pub use gate::{Expander, ExpanderControls, Gate, GateControls};
pub use key::Key;
pub use upward::{UpwardCompressor, UpwardControls, UpwardExpander};
