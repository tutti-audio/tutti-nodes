#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod additive;
mod fm;
mod fof;
mod grains;
mod source;
mod vosim;

pub use additive::{Additive, AdditiveControls};
pub use fm::{Fm, FmControls};
pub use fof::{Fof, FofControls};
pub use grains::{GrainControls, Grains};
pub use source::{GRID, MAX_AMPLITUDE};
pub use tutti_dsp_fir::{Oversampling, OversamplingFactor};
pub use tutti_dsp_synthesis::{
    Algorithm, AlgorithmError, FmPatch, GrainSource, HarmonicSeries, MAX_OPERATORS, MAX_PARTIALS,
    MaxGrains, Operator, OperatorCount, OperatorFrequency, OperatorSpec, Partial, PartialCount,
    Partials, PulseCount, Route,
};
pub use vosim::{Vosim, VosimControls};
