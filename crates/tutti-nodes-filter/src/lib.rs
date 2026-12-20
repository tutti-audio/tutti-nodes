#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod design;
mod svf;

pub use design::{GRID, MAX_CUTOFF_OF_RATE, MAX_RESONANCE, MIN_CUTOFF, MIN_RESONANCE, Response};
pub use svf::{Svf, SvfControls};
