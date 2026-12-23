#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod follower;
mod lfo;

pub use follower::{EnvelopeFollower, EnvelopeFollowerControls};
pub use lfo::{Lfo, LfoControls};
pub use tutti_dsp_oscillator::LfoWave;

/// The step of the control grid of the nodes of this crate, in frames: a node takes its controls at
/// every frame that is a multiple of it, counted from frame 0 of the graph's outputs.
pub const GRID: usize = 16;
