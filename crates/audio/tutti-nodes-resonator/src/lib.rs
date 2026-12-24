#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod bowed;
mod brass;
mod clarinet;
mod double_reed;
mod flute;
mod formant;
mod modal;
mod piano;
mod pick;
mod pluck;
mod runner;
mod waveguide;

pub use bowed::{BowedString, BowedStringControls};
pub use brass::{Brass, BrassControls, Harmonic};
pub use clarinet::{Clarinet, ClarinetControls};
pub use double_reed::{DoubleReed, DoubleReedControls};
pub use flute::{Flute, FluteControls};
pub use formant::{FormantFilter, FormantFilterControls, Voice, Vowel};
pub use modal::{ModalResonator, ModalResonatorControls};
pub use piano::{PianoNote, PianoNoteControls};
pub use pick::{PickComb, PickCombControls};
pub use pluck::{PluckedString, PluckedStringControls};
pub use runner::{GRID, MAX_DECAY};
pub use tutti_dsp_fir::OversamplingFactor;
pub use tutti_dsp_synthesis::{MAX_MODES, Mode, ModeCount, Modes};
pub use tutti_dsp_waveguide::{
    ApexRatio, DynamicsBandwidth, HighestPitch, Inharmonicity, JetRatio, LipDamping, LowestPitch,
    PressureRecovery, RadiationLoss, ReedAperture, ReflectionPole,
};
pub use tutti_dsp_waveguide::{
    BridgeCoupling, FeltExponent, FeltHysteresis, FeltStiffness, HammerMass, StrikePosition,
    StringCount, StringImpedance,
};
pub use waveguide::{WaveguideString, WaveguideStringControls};
