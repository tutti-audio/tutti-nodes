//! Change a sound frequency by frequency: shift its pitch, remove noise, split off the drums.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here cut the sound into short overlapping pieces, work on the
//! frequencies in each, and put it back together. This is called the *short-time Fourier
//! transform*.
//!
//! The nodes need the feature `fft`, which is off by default.
//!
//! # Examples
//!
//! A 440 Hz tone goes through a pitch shifter and comes out an octave higher:
//!
#![cfg_attr(feature = "fft", doc = "```")]
#![cfg_attr(not(feature = "fft"), doc = "```ignore")]
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_spectral::tutti_units::{Amplitude, Hz, Mix, Semitones};
//! use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // Pieces of 2048 samples, one every 512. Shift 12 semitones up, and hear only the result.
//! let window = WindowLength::new(Samples::new(2_048)).ok_or("window")?;
//! let hop = HopSize::new(Samples::new(512)).ok_or("hop")?;
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (shifter, _knobs) =
//!     PitchShifter::new(ChannelMap::MONO, window, hop, Semitones::new(12.0), Mix::WET)?;
//!
//! let (tone_key, shifter_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(shifter_key, shifter)?;
//! let [signal, _semitones, _mix] = ports.audio_inputs().indices()?;
//! let [out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(shifter_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(shifter_key, out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play one second.
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(48_000), |_, _, planes| {
//!     heard.extend_from_slice(planes.plane(0));
//! });
//!
//! // Count the upward zero crossings of the second half: 880 Hz is 440 of them.
//! let crossings = heard[24_000..].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
//! assert!((crossings as i32 - 440).abs() <= 3, "{crossings}");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! With the feature on:
//!
//! - `PitchShifter`: raises or lowers the pitch without changing the speed.
//! - `Denoiser`: removes steady noise, such as hiss.
//! - `Hpss`: splits a signal into sustained tones and drum hits.
//! - `CrossSynthesizer`: a vocoder, which makes a synthesizer "talk".
//!
//! # Latency
//!
//! A node that works on pieces must collect a whole piece before it can answer, so every node here
//! delays the sound, by at least the window. That is its *latency*. The node reports it to the
//! graph, which delays parallel paths to match.
//!
//! # Changing a control
//!
//! Settings that are knobs can be changed from any thread, through the struct that `new` returns.
//! Most knobs also have a *control input* on the node: a mono audio input whose value is added to
//! the knob. With nothing wired it adds nothing, and a NaN or infinity there is ignored.
//!
//! The nodes read their knobs every 16 frames, counted from the first frame the graph plays.
//! A change is heard from the next piece of sound the node starts, except the pitch shifter's mix,
//! which is applied to the output at once.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! `tutti_units`. Use them from there, and you need not add them to your `Cargo.toml` at a matching
//! version.
//!
//! # Crate features
//!
//! - `fft` (off by default): the nodes. They use an FFT, which needs the standard library.
//! - `serde` (off by default): with `fft`, `Serialize` and `Deserialize` for the settings types.
//!
//! The crate needs the standard library and 64-bit atomics.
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
pub use denoiser::{Denoiser, DenoiserControls, DenoiserError, NoiseSetting, ProfileCell};
#[cfg(feature = "fft")]
pub use hpss::{Hpss, HpssControls};
#[cfg(feature = "fft")]
pub use pitch_shifter::{PitchShifter, PitchShifterControls};
#[cfg(feature = "fft")]
pub use rule::{RuleWiring, SmoothedControls, SubtractionControls, TunedRule};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
#[cfg(feature = "fft")]
pub use tutti_buffers;
/// The rules and settings that decide how much of each frequency to keep, re-exported.
#[cfg(feature = "fft")]
pub use tutti_dsp_spectral_mask;
#[cfg(feature = "fft")]
pub use tutti_dsp_spectral_mask::{
    CrossSynthesisError, GainRule, HpssConfig, KernelLength, Lifter, LogSpectralAmplitude, Margin,
    MaskError, MaskKind, MaskRule, NoiseAverager, NoiseProfile, OverSubtraction, Power,
    SearchWindow, SearchWindowError, Smoothing, SpectralFloor, SpectralSubtraction, Wiener,
};
/// The window and hop lengths of the frequency analysis, re-exported.
#[cfg(feature = "fft")]
pub use tutti_dsp_stft;
#[cfg(feature = "fft")]
pub use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
#[cfg(feature = "fft")]
pub use tutti_graph_node;
/// The control inputs of a node and the transport it follows, re-exported.
#[cfg(feature = "fft")]
pub use tutti_nodes_control;
#[cfg(feature = "fft")]
pub use tutti_nodes_control::Ports;
/// The parameter values behind the knobs of a node, re-exported.
#[cfg(feature = "fft")]
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
#[cfg(feature = "fft")]
pub use tutti_rt_metrics;
/// The spectrum a display reads, re-exported.
#[cfg(feature = "fft")]
pub use tutti_spectrum;
#[cfg(feature = "fft")]
pub use tutti_spectrum::{Bin, ColumnCount, Spectrum};
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
#[cfg(feature = "fft")]
pub use tutti_units;

#[cfg(all(doctest, feature = "fft"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
