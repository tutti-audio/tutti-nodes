#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod crossfade;
mod fade;
mod gain;
mod mix;
mod scale;
mod vca;
mod weigh;

pub use crossfade::{Crossfade, CrossfadeControls};
pub use fade::{Fade, FadeControls};
pub use gain::{Gain, GainControls};
pub use mix::{Mix, MixControls};
pub use tutti_dsp_interpolation::FadeLaw;
pub use vca::Vca;
pub use weigh::GRID;
