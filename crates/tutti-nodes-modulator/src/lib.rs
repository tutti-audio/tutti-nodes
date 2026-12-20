#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod tremolo;

pub use tremolo::{Tremolo, TremoloControls};
pub use tutti_dsp_oscillator::LfoWave;

/// The step of the control grid of every modulator, in frames: a node reads its controls at every
/// frame that is a multiple of it, counted from frame 0 of the graph's outputs.
pub const GRID: usize = 16;

use tutti_units::{Hz, SampleRate};

/// Half the sample rate, the largest frequency a modulator is aimed at.
fn nyquist(rate: SampleRate) -> Hz {
    Hz::new(rate.get() / 2.0)
}
