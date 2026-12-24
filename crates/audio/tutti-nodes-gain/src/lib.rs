#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-gain needs native 64-bit atomics: it is a graph node, whose controls and \
     readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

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
