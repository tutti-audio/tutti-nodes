#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-resonator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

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
mod string_loss;
mod waveguide;

pub use bowed::{BowedString, BowedStringControls};
pub use brass::{Brass, BrassControls, Harmonic};
pub use clarinet::{Clarinet, ClarinetControls};
pub use double_reed::{DoubleReed, DoubleReedControls};
pub use flute::{Flute, FluteControls};
pub use formant::{FormantFilter, FormantFilterControls, Voice, Vowel};
pub use modal::{ModalResonator, ModalResonatorControls};
pub use piano::{PianoNote, PianoNoteControls, PianoRatio};
pub use pick::{PickComb, PickCombControls};
pub use pluck::{PluckedString, PluckedStringControls};
pub use runner::{GRID, MAX_DECAY};
pub use tutti_dsp_fir::OversamplingFactor;
pub use tutti_dsp_synthesis::{MAX_MODES, Mode, ModeCount, Modes};
pub use tutti_dsp_waveguide::{
    ApexRatio, BowedLoss, DecayStretch, DynamicsBandwidth, HighestPitch, Inharmonicity, JetOffset,
    JetRatio, LipDamping, LowestPitch, PressureRecovery, RadiationLoss, ReedAperture,
    ReflectionPole,
};
pub use tutti_dsp_waveguide::{
    BridgeAdmittance, DecayPoint, FeltExponent, FeltHysteresis, FeltStiffness, GuitarStrings,
    HammerMass, StrikePosition, StringCount, StringDecay, StringImpedance, StringLoss,
};
pub use waveguide::{WaveguideString, WaveguideStringControls};
