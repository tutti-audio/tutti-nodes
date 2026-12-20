#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod freeverb;
mod stage;

pub use freeverb::{Freeverb, FreeverbControls};
pub use stage::{GRID, MAX_PRE_DELAY, WET_MAX, WET_MIN, WIDTH_MAX};
