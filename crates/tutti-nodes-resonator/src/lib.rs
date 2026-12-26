//! Resonator nodes for an audio graph: make a sound ring like a struck bar, or sing a vowel.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. A *resonator* rings at certain frequencies when a signal drives it, as a bell
//! does when struck.
//!
//! # Examples
//!
//! A *formant filter* gives a plain tone the colour of a sung vowel. Here a 600 Hz tone goes
//! through it. That is the strongest frequency of a bass singer's "ah", and far from those of "ee":
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_resonator::tutti_units::{Amplitude, Hz, Mix};
//! use tutti_nodes_resonator::{FormantFilter, Voice, Vowel};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(600.0), Amplitude::UNITY);
//! let (mouth, knobs) = FormantFilter::<f32>::new(ChannelMap::MONO, Voice::Bass, Vowel::A);
//!
//! // Add the two nodes and a speaker, each under a key you choose, and wire them in a row.
//! let (tone_key, mouth_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(mouth_key, mouth)?;
//! let [source, _mix] = ports.audio_inputs().indices()?;
//! let [mouth_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(mouth_key, source)))?;
//! graph.connect(Wire::audio(Port::new(mouth_key, mouth_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play 200 ms, and note the loudest sample of the second half.
//! let mut loudest = || {
//!     let mut all = Vec::new();
//!     renderer.render(Samples::new(9_600), |_, _, planes| all.extend_from_slice(planes.plane(0)));
//!     all[4_800..].iter().fold(0.0f32, |p, x| p.max(x.abs()))
//! };
//! assert!(loudest() > 0.8); // "ah" lets it through
//!
//! // From any thread: move all the way to "ee".
//! knobs.toward.store(Vowel::I);
//! knobs.mix.store(Mix::MAX);
//! assert!(loudest() < 0.3);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - [`ModalResonator`]: a struck object, such as a bar, a plate or a drum. Feed it clicks or
//!   noise.
//! - [`FormantFilter`]: a mouth. Feed it a buzz, such as a saw wave, to make it sing.
//!
//! # Changing a control
//!
//! Each node's `new` returns the node and its knobs, such as [`ModalResonatorControls`]. Store a
//! value in them from any thread; it never waits for the audio thread.
//!
//! Some knobs also have a *control input*, a mono audio input. What you wire to it is added to the
//! knob's value: in octaves for a frequency (1.0 doubles it), and in the knob's own unit otherwise.
//! An input with nothing wired adds nothing.
//!
//! Knobs are read every [`GRID`] samples (16), counted from the first sample the graph plays, and
//! glided to over 5 ms. Control inputs are read every 8 samples.
//!
//! # Resting
//!
//! There is no latency. Once its inputs are silent and its ring has faded to `Idle::FLOOR` of
//! `tutti-nodes-idle`, or is exactly zero, a node clears its memory and asks the
//! graph to stop calling it. Sound or a new knob value wakes it.
//!
//! A NaN or an infinity in the signal passes through, and the node then clears its memory.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Voice`], [`Vowel`] and the modes
//!   of `tutti-dsp-synthesis`.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-resonator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod formant;
mod modal;
mod runner;

pub use formant::{FormantFilter, FormantFilterControls, Voice, Vowel};
pub use modal::{ModalResonator, ModalResonatorControls};
pub use runner::{GRID, MAX_DECAY};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The modes a [`ModalResonator`] rings at, re-exported.
pub use tutti_dsp_synthesis;
pub use tutti_dsp_synthesis::{MAX_MODES, Mode, ModeCount, Modes};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
