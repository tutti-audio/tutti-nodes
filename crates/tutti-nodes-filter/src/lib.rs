#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod design;
mod svf;

pub use design::{GRID, Response};
pub use svf::{Svf, SvfControls};
