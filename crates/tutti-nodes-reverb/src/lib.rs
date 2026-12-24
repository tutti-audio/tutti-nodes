#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-reverb needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

#[cfg(feature = "fft")]
mod convolution;
mod decorrelator;
mod early;
mod fdn;
mod fixed;
mod freeverb;
mod plate;
#[cfg(feature = "fft")]
mod shimmer;
mod spring;
mod stage;

#[cfg(feature = "fft")]
pub use convolution::{ConvolutionReverb, ConvolutionReverbControls};
pub use decorrelator::Decorrelator;
pub use early::EarlyReflections;
pub use fdn::{Fdn, FdnControls, MAX_FDN_LINES};
pub use freeverb::{Freeverb, FreeverbControls};
pub use plate::{Plate, PlateControls};
#[cfg(feature = "fft")]
pub use shimmer::{Shimmer, ShimmerControls};
pub use spring::{Spring, SpringControls};
pub use stage::{GRID, MAX_PRE_DELAY, WET_MAX, WET_MIN, WIDTH_MAX};
#[cfg(feature = "fft")]
pub use tutti_dsp_stft::{HopSize, PitchShift, WindowLength};
