#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod chaos;
mod minblep;
mod noise;
mod oscillator;
mod source;
mod wavetable;

pub use chaos::{Chaos, ChaosControls, ChaosSystem};
pub use minblep::MinBlepOscillator;
pub use noise::{Noise, NoiseControls};
pub use oscillator::{Oscillator, OscillatorControls};
pub use source::MAX_AMPLITUDE;
pub use tutti_dsp_chaos::{
    Coefficient, Henon, HenonA, HenonB, Logistic, LogisticRate, Lorenz, Rossler, StepSize,
};
pub use tutti_dsp_noise::NoiseColour;
pub use tutti_dsp_oscillator::{MinBlepTable, MinBlepWave, OscillatorWave};
pub use tutti_dsp_synthesis::Wavetable;
pub use wavetable::{WavetableControls, WavetableOscillator};
