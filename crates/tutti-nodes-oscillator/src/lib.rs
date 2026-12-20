#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod oscillator;

pub use oscillator::{MAX_AMPLITUDE, Oscillator, OscillatorControls};
pub use tutti_dsp_oscillator::OscillatorWave;
