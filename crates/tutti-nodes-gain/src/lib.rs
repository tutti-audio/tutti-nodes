#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod fade;
mod gain;
mod mix;
mod scale;
mod weigh;

pub use fade::{Fade, FadeControls};
pub use gain::{Gain, GainControls};
pub use mix::{Mix, MixControls};
pub use weigh::GRID;
