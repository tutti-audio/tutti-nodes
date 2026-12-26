#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-modulator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod auto_pan;
mod ring;
mod shifter;
mod tremolo;

/// The cell a synced node reads its transport from.
pub use arc_lend::Publisher;
pub use auto_pan::{AutoPan, AutoPanControls, SyncedAutoPanControls};
pub use ring::{RingModulator, RingModulatorControls};
pub use shifter::{FrequencyShifter, FrequencyShifterControls};
pub use tremolo::{SyncedTremoloControls, Tremolo, TremoloControls};
pub use tutti_dsp_oscillator::LfoWave;
/// Why `prepare` refuses a synced node's transport.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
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
