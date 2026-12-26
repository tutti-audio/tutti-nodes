//! Distortion nodes for an audio graph: add warmth, grit or a lo-fi crunch to a sound.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here bend the shape of the wave, which adds *harmonics*: higher
//! tones above the ones already there.
//!
//! # Examples
//!
//! A 440 Hz tone goes through a soft distortion to a speaker. Turning up the *drive*, the gain into
//! the distortion, flattens the top of the wave:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_distortion::tutti_units::{Amplitude, Drive, Hz};
//! use tutti_nodes_distortion::{Curve, Waveshape, Waveshaper};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (shaper, knobs) = Waveshaper::<f32>::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
//!
//! // Add the two nodes and a speaker, each under a key you choose, and wire them in a row.
//! let (tone_key, shaper_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(shaper_key, shaper)?;
//! let [signal, _drive] = ports.audio_inputs().indices()?;
//! let [shaper_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(shaper_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(shaper_key, shaper_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play 10 ms. Return the loudest sample, and the average size.
//! let mut play = || {
//!     let mut all = Vec::new();
//!     renderer.render(Samples::new(480), |_, _, planes| all.extend_from_slice(planes.plane(0)));
//!     let peak = all.iter().fold(0.0f32, |p, x| p.max(x.abs()));
//!     (peak, all.iter().map(|x| x.abs()).sum::<f32>() / 480.0)
//! };
//! let (peak, soft) = play();
//! assert!((peak - 0.762).abs() < 0.01); // tanh(1)
//!
//! // From any thread, at any time: more drive.
//! knobs.drive.store(Drive::new(10.0));
//! let (peak, hard) = play();
//! assert!((peak - 1.0).abs() < 0.01); // the top is now flat at 1
//! assert!(hard > soft + 0.3); // and the wave is closer to a square
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! For warmth and grit:
//!
//! - [`Waveshaper`]: bends the wave by a curve you pick. Start here.
//! - [`DiodeClipper`]: the sound of a guitar pedal's clipping circuit.
//! - [`TubeStage`]: the sound of a valve amplifier stage.
//! - [`Hysteresis`]: the magnetic memory of tape and transformers.
//!
//! For a lo-fi, digital sound:
//!
//! - [`BitCrusher`]: fewer bits and a lower sample rate, on purpose.
//!
//! To store a signal in fewer bits and hide the damage:
//!
//! - [`Quantizer`]: rounds to a file format such as 16 bits, with dither.
//!
//! # Changing a control
//!
//! Every node but [`Quantizer`] has controls, and each can be moved in two ways, which add up:
//!
//! - **By your program.** `new` returns the node and its knobs, a struct such as
//!   [`WaveshaperControls`]. Store a value in it from any thread. It never waits for the audio
//!   thread.
//! - **By a signal.** Each knob has a *control input* on the node, a mono audio input. What you
//!   wire to it, such as a slow wave, is added to the knob's value.
//!
//! How an input adds depends on the knob:
//!
//! | Knob | What 1.0 on its input does |
//! |---|---|
//! | a drive in dB | adds 1 dB |
//! | [`Waveshaper`]'s drive, a cutoff or a hold | doubles it |
//! | the bit depth | adds 1 bit |
//!
//! A knob is limited to its range, listed on its struct, where the node reads it. An input with
//! nothing wired adds nothing, and a NaN or an infinity on one is ignored.
//!
//! [`Waveshaper`] reads its drive at every sample. The others read their knobs and inputs every
//! [`GRID`] samples (16), counted from the first sample the graph plays. So the output is the same,
//! bit for bit, however the sound is cut into blocks.
//!
//! # Oversampling
//!
//! Harmonics above half the sample rate come back as wrong pitches, called *aliasing*. Most nodes
//! here can run at a multiple of the sample rate and filter those away: pass an
//! [`OversamplingFactor`] to `new`, or `None`.
//!
//! Oversampling costs more processing and adds *latency* (a delay from input to output), which the
//! node reports to the graph. [`BitCrusher`] has none, as aliasing is its sound.
//!
//! The filter is the half-band filter of `tutti-dsp-fir`. It passes frequencies up to 0.9 of half
//! the graph's sample rate and holds what is above that half 100 dB down.
//!
//! # Resting
//!
//! A node whose inputs stay silent lets its sound die away and then asks the graph to stop calling
//! it. [`Hysteresis`] and a dithering [`Quantizer`] never do.
//! Sound or a new knob value wakes a resting node, and it then plays as if it had been called all
//! along.
//!
//! A node added while the graph is playing takes its knobs at once. The nodes that read every
//! [`GRID`] samples read their control inputs from the next such sample on.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for the settings of the crates below.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-distortion needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod bit_crusher;
mod diode_clipper;
mod hysteresis;
mod quantizer;
mod shaper;
mod stage;
mod tube_stage;
mod waveshaper;

pub use bit_crusher::{BitCrusher, BitCrusherControls};
pub use diode_clipper::{DiodeClipper, DiodeClipperControls};
pub use hysteresis::{Hysteresis, HysteresisControls};
pub use quantizer::{Quantizer, QuantizerReadings};
pub use tube_stage::{TubeStage, TubeStageControls};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The oversampling factors, re-exported.
pub use tutti_dsp_fir;
pub use tutti_dsp_fir::OversamplingFactor;
/// The drive settings and curve shapes of the distortion nodes, re-exported.
pub use tutti_dsp_nonlinear;
pub use tutti_dsp_nonlinear::{ClipperDrive, HysteresisDrive, TubeDrive};
/// The curves and materials that shape the distortion.
pub use tutti_dsp_nonlinear::{Curve, HysteresisMaterial, SecondOrderCurve, Waveshape};
/// The dither and noise shaping settings of a [`Quantizer`], re-exported.
pub use tutti_dsp_quantization;
pub use tutti_dsp_quantization::{DitherShape, NoiseShaping, NoiseShapingError, SigmaDeltaOrder};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
pub use waveshaper::{Waveshaper, WaveshaperControls};

/// The number of samples between two readings of the knobs of the circuit nodes and the bit
/// crusher.
///
/// A node reads them at every sample that is a multiple of this, counted from the first sample the
/// graph plays. The circuits then glide to the new value over as many samples.
pub const GRID: usize = 16;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
