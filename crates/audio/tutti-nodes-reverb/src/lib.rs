#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(feature = "fft")]
mod convolution;
mod decorrelator;
mod early;
mod fdn;
mod fixed;
mod freeverb;
mod plate;
mod spring;
mod stage;

#[cfg(feature = "fft")]
pub use convolution::{ConvolutionReverb, ConvolutionReverbControls};
pub use decorrelator::Decorrelator;
pub use early::EarlyReflections;
pub use fdn::{Fdn, FdnControls, MAX_FDN_LINES};
pub use freeverb::{Freeverb, FreeverbControls};
pub use plate::{Plate, PlateControls};
pub use spring::{Spring, SpringControls};
pub use stage::{GRID, MAX_PRE_DELAY, WET_MAX, WET_MIN, WIDTH_MAX};
