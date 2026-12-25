#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-synthesis needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod additive;
mod fm;
mod fof;
mod grains;
mod source;
mod vosim;

pub use additive::{Additive, AdditiveControls};
pub use fm::{Fm, FmControls};
pub use fof::{Fof, FofControls, FofReadings};
pub use grains::{GrainControls, GrainReadings, Grains};
pub use source::{GRID, MAX_AMPLITUDE};
pub use tutti_dsp_fir::{Oversampling, OversamplingFactor};
pub use tutti_dsp_synthesis::{
    Algorithm, AlgorithmError, FmPatch, GrainSource, HarmonicSeries, MAX_OPERATORS, MAX_PARTIALS,
    MaxGrains, Operator, OperatorCount, OperatorFrequency, OperatorSpec, Partial, PartialCount,
    Partials, PulseCount, Route,
};
pub use vosim::{Vosim, VosimControls};
