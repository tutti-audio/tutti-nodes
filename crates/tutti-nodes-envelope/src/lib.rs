#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod envelope;

pub use envelope::{Envelope, EnvelopeControls, GRID, MAX_STAGE_TIME};
pub use tutti_dsp_interpolation::Law;
pub use tutti_dsp_synthesis::{EnvelopeCurve, EnvelopePace};
