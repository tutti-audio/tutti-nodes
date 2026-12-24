#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod auto_pan;
mod ring;
mod shifter;
mod sync;
mod tremolo;

/// The cell a synced node reads its transport from.
pub use arc_lend::Publisher;
pub use auto_pan::{AutoPan, AutoPanControls, SyncedAutoPanControls};
pub use ring::{RingModulator, RingModulatorControls};
pub use shifter::{FrequencyShifter, FrequencyShifterControls};
pub use tremolo::{SyncedTremoloControls, Tremolo, TremoloControls};
pub use tutti_dsp_oscillator::LfoWave;
/// The playback state a synced node reads.
pub use tutti_timeline;

/// The step of the control grid of every modulator, in frames: a node aims its effect at its cells
/// at every frame that is a multiple of it, counted from frame 0 of the graph's outputs. A control
/// input is added at every frame.
pub const GRID: usize = 16;

use tutti_units::{Hz, SampleRate};

/// Half the sample rate, the largest frequency a modulator is aimed at.
fn nyquist(rate: SampleRate) -> Hz {
    Hz::new(rate.get() / 2.0)
}
