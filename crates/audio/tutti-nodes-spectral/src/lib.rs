#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "fft")]
mod pitch_shifter;

#[cfg(feature = "fft")]
pub use pitch_shifter::{PitchShifter, PitchShifterControls};
#[cfg(feature = "fft")]
pub use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
