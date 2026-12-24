#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod bit_crusher;
mod diode_clipper;
mod hysteresis;
mod quantizer;
mod stage;
mod tube_stage;
mod waveshaper;

pub use bit_crusher::{BitCrusher, BitCrusherControls};
pub use diode_clipper::{DiodeClipper, DiodeClipperControls};
pub use hysteresis::{Hysteresis, HysteresisControls};
pub use quantizer::{Quantizer, QuantizerReadings};
pub use tube_stage::{TubeStage, TubeStageControls};
pub use tutti_dsp_fir::OversamplingFactor;
pub use tutti_dsp_nonlinear::{ClipperDrive, HysteresisDrive, TubeDrive};
pub use tutti_dsp_quantization::{DitherShape, NoiseShaping, NoiseShapingError, SigmaDeltaOrder};
pub use waveshaper::{Waveshaper, WaveshaperControls};

/// The frames between two reads of the controls of the circuits and the crusher: each is aimed at
/// every frame that is a multiple of it (counted from frame 0 of the graph's outputs), and the dsp
/// ramps of the circuits are as long.
pub const GRID: usize = 16;
