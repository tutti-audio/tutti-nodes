#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod bowed;
mod clarinet;
mod flute;
mod formant;
mod modal;
mod pick;
mod pluck;
mod runner;
mod waveguide;

pub use bowed::{BowedString, BowedStringControls};
pub use clarinet::{Clarinet, ClarinetControls};
pub use flute::{Flute, FluteControls};
pub use formant::{FormantFilter, FormantFilterControls, Voice, Vowel};
pub use modal::{ModalResonator, ModalResonatorControls};
pub use pick::{PickComb, PickCombControls};
pub use pluck::{PluckedString, PluckedStringControls};
pub use runner::{GRID, MAX_DECAY};
pub use tutti_dsp_fir::OversamplingFactor;
pub use tutti_dsp_synthesis::{MAX_MODES, Mode, ModeCount, Modes};
pub use tutti_dsp_waveguide::{
    DynamicsBandwidth, HighestPitch, Inharmonicity, JetRatio, LowestPitch, ReflectionPole,
};
pub use waveguide::{WaveguideString, WaveguideStringControls};
