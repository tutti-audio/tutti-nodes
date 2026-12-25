#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-spectral needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

#[cfg(feature = "fft")]
mod cross_synthesizer;
#[cfg(feature = "fft")]
mod denoiser;
#[cfg(feature = "fft")]
mod geometry;
#[cfg(feature = "fft")]
mod hpss;
#[cfg(feature = "fft")]
mod pitch_shifter;
#[cfg(feature = "fft")]
mod rule;
#[cfg(feature = "fft")]
mod stream;

#[cfg(feature = "fft")]
pub use cross_synthesizer::{
    CrossSynthesizer, CrossSynthesizerControls, CrossSynthesizerError, CrossSynthesizerReadings,
};
#[cfg(feature = "fft")]
pub use denoiser::{Denoiser, DenoiserError, NoiseSetting, ProfileCell};
#[cfg(feature = "fft")]
pub use hpss::{Hpss, HpssControls};
#[cfg(feature = "fft")]
pub use pitch_shifter::{PitchShifter, PitchShifterControls};
#[cfg(feature = "fft")]
pub use rule::{RuleWiring, SmoothedControls, SubtractionControls, TunedRule};
#[cfg(feature = "fft")]
pub use tutti_dsp_spectral_mask::{
    CrossSynthesisError, GainRule, HpssConfig, KernelLength, Lifter, LogSpectralAmplitude, Margin,
    MaskError, MaskKind, MaskRule, NoiseAverager, NoiseProfile, OverSubtraction, Power,
    SearchWindow, SearchWindowError, Smoothing, SpectralFloor, SpectralSubtraction, Wiener,
};
#[cfg(feature = "fft")]
pub use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
#[cfg(feature = "fft")]
pub use tutti_nodes_control::Ports;
#[cfg(feature = "fft")]
pub use tutti_spectrum::{Bin, ColumnCount, Spectrum};
