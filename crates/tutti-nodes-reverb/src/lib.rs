#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod fdn;
mod freeverb;
mod plate;
mod spring;
mod stage;

pub use fdn::{Fdn, FdnControls, MAX_FDN_LINES};
pub use freeverb::{Freeverb, FreeverbControls};
pub use plate::{Plate, PlateControls};
pub use spring::{Spring, SpringControls};
pub use stage::{GRID, MAX_PRE_DELAY, WET_MAX, WET_MIN, WIDTH_MAX};
