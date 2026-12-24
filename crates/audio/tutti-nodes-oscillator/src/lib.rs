#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-oscillator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod chaos;
#[cfg(feature = "min-blep-design")]
mod design;
mod minblep;
mod noise;
mod oscillator;
mod pulse;
mod source;
mod synced;
mod wavetable;

pub use chaos::{Chaos, ChaosCoefficients, ChaosControls, ChaosReadings, ChaosSystem};
#[cfg(feature = "min-blep-design")]
pub use design::{MinBlepDesignError, design_min_blep_table};
pub use minblep::MinBlepOscillator;
pub use noise::{Noise, NoiseControls};
pub use oscillator::{Oscillator, OscillatorControls};
pub use pulse::{PulseControls, PulseOscillator};
pub use source::MAX_AMPLITUDE;
pub use synced::{MinBlepSynced, SyncedControls, SyncedOscillator};
pub use tutti_dsp_chaos::{
    Coefficient, Henon, HenonA, HenonB, Logistic, LogisticRate, Lorenz, Rossler, StepSize,
};
#[cfg(feature = "min-blep-design")]
pub use tutti_dsp_fir::FirError;
pub use tutti_dsp_noise::NoiseColour;
#[cfg(feature = "min-blep-design")]
pub use tutti_dsp_oscillator::MinBlepError;
pub use tutti_dsp_oscillator::{MinBlepTable, MinBlepWave, OscillatorWave};
pub use tutti_dsp_synthesis::Wavetable;
pub use wavetable::{WavetableControls, WavetableOscillator};
