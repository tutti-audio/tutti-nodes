//! Synthesizer voices for an audio graph: FM, additive, vowel-like and granular sound.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here make it: each has no signal input, and plays for as long as the
//! graph runs.
//!
//! # Examples
//!
//! An *FM* voice makes rich tones by letting one sine wave bend another. How much it bends is the
//! *index*: at 0 you hear a plain sine, and turning it up makes the tone brighter.
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_synthesis::tutti_units::{Hz, ModulationIndex};
//! use tutti_nodes_synthesis::{Algorithm, Fm, FmPatch, OperatorCount};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // Two operators (sine waves): the first bends the second.
//! let patch = FmPatch::new(Algorithm::chain(OperatorCount::new(2).unwrap()));
//! let (voice, knobs) = Fm::<f32>::new(patch, Hz::new(440.0));
//!
//! // Add the voice and a speaker, each under a key you choose, and wire them.
//! let voice_key = NodeKey::new(1);
//! let [voice_out] = graph.add(voice_key, voice)?.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(voice_key, voice_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play 100 ms, and add up how far the wave moves.
//! let mut movement = || {
//!     let (mut last, mut sum) = (0.0f32, 0.0f32);
//!     renderer.render(Samples::new(4_800), |_, _, planes| {
//!         for &x in planes.plane(0) {
//!             sum += (x - last).abs();
//!             last = x;
//!         }
//!     });
//!     sum
//! };
//! let plain = movement();
//!
//! // From any thread: turn the index up. The wave gets busier, which you hear as brighter.
//! knobs.index.store(ModulationIndex::clamped(5.0));
//! movement(); // the change glides in here
//! assert!(movement() > 2.0 * plain);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! These nodes play on without stopping. To give a note a start and an end, send one through `Vca`
//! of `tutti-nodes-gain`, shaped by an `Envelope` (a volume curve over a note) of
//! `tutti-nodes-modulation`.
//!
//! # Which node?
//!
//! - [`Fm`]: bells, electric pianos, brass. Sine waves bending each other.
//! - [`Additive`]: organ-like tones, a sum of sine waves you choose.
//! - [`Vosim`] and [`Fof`]: vowel-like, singing tones.
//! - [`Grains`]: clouds of tiny pieces cut from a recording, for textures.
//!
//! For plain waves and noise, use `tutti-nodes-oscillator`.
//!
//! # Changing a control
//!
//! Every control can be moved in two ways, which add up:
//!
//! - **By your program.** `new` returns the node and its knobs, a struct such as [`FmControls`].
//!   Store a value in it from any thread. It never waits for the audio thread.
//! - **By a signal.** Each knob has a *control input* on the node, a mono audio input. What you
//!   wire to it, such as a slow wave, is added to the knob's value.
//!
//! How an input adds depends on the knob:
//!
//! | Knob | What 1.0 on its input does |
//! |---|---|
//! | a frequency, a formant, a bandwidth or a density | doubles it |
//! | a level or an amplitude | adds 1 dB |
//! | anything else | adds 1 in the knob's unit, such as 1 second or 1 cent |
//!
//! A knob is limited to its range, listed on its struct, where the node reads it. An input with
//! nothing wired adds nothing, and a NaN or an infinity on one is ignored.
//!
//! Knobs are read every [`GRID`] samples (16), counted from the first sample the graph plays. Each
//! node's page says which inputs are read at every sample.
//!
//! # Latency and resting
//!
//! Only [`Fm`] has *latency* (a delay before its sound comes out). No node here ever rests: the
//! graph calls it in every block.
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
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The oversampling settings of [`Fm`], re-exported.
pub use tutti_dsp_fir;
pub use tutti_dsp_fir::{Oversampling, OversamplingFactor};
/// The settings of an [`Oversampling`] filter.
pub use tutti_dsp_fir::{Passband, Stopband};
/// The patches, partials and grain sources the synthesis nodes take, re-exported.
pub use tutti_dsp_synthesis;
pub use tutti_dsp_synthesis::{
    Algorithm, AlgorithmError, FmPatch, GrainSource, HarmonicSeries, MAX_OPERATORS, MAX_PARTIALS,
    MaxGrains, Operator, OperatorCount, OperatorFrequency, OperatorSpec, Partial, PartialCount,
    Partials, PulseCount, Route,
};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
pub use vosim::{Vosim, VosimControls};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
