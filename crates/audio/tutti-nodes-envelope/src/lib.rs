#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-envelope needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod envelope;

pub use envelope::{Envelope, EnvelopeControls, GRID, MAX_STAGE_TIME};
pub use tutti_dsp_interpolation::Law;
pub use tutti_dsp_synthesis::{EnvelopeCurve, EnvelopePace};
