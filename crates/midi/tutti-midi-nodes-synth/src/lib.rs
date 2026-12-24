#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod instrument;
mod voice;

pub use instrument::{GAIN_RAMP, Instrument, InstrumentControls, MAX_LEVEL};
pub use voice::InstrumentVoice;
