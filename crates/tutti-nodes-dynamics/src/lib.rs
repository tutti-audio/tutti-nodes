//! Nodes for an audio graph that change the volume of a sound by how loud it is.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here are compressors, gates, limiters and their relatives. Engineers
//! call them *dynamics processors*.
//!
//! Levels are in *decibels* (dB): 0 dB is full scale, and every -6 dB halves the size.
//!
//! # Examples
//!
//! A *compressor* turns loud sound down. It can listen to a second signal, called the *side-chain*,
//! and turn the first one down when the second is loud. Radio does this to lower music while
//! someone talks, which is called *ducking*.
//!
//! Here a 440 Hz tone is the music, and a loud buzz stands in for the voice:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_dynamics::tutti_units::{Amplitude, Db, Hz, Seconds};
//! use tutti_nodes_dynamics::{Compressor, Key};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let half = Amplitude::new(0.5).unwrap();
//! let (music, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), half);
//! let (voice, _) = Oscillator::<f32>::new(OscillatorWave::Square, Hz::new(100.0), Amplitude::UNITY);
//!
//! // A compressor with a side-chain has a second input for the signal it listens to.
//! let (ducker, knobs) = Compressor::<f32>::new(ChannelMap::MONO, Key::SideChain);
//! knobs.threshold.store(Db::new(-20.0)); // start where the voice is louder than this
//! knobs.release.store(Seconds::new(1.0)); // and come back slowly
//!
//! let (music_key, voice_key, ducker_key) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
//! graph.add(music_key, music)?;
//! let [voice_out] = graph.add(voice_key, voice)?.audio_outputs().indices()?;
//! let ports = graph.add(ducker_key, ducker)?;
//! // The signal, the side-chain, then one control input per knob.
//! let [_signal, side_chain, ..] = ports.audio_inputs().indices::<7>()?;
//! let speaker = NodeKey::new(4);
//! graph.add_output(speaker, ChannelMap::MONO)?;
//!
//! // The music goes through the compressor to the speaker.
//! graph.connect_audio(music_key, ducker_key)?;
//! graph.connect_audio(ducker_key, speaker)?;
//! graph.commit()?;
//!
//! // On the audio thread: play half a second, and note the loudest sample of its last 100 ms.
//! let mut loudest = || {
//!     let mut all = Vec::new();
//!     renderer.render(Samples::new(24_000), |_, _, planes| all.extend_from_slice(planes.plane(0)));
//!     all[19_200..].iter().fold(0.0f32, |peak, x| peak.max(x.abs()))
//! };
//! // Nothing is on the side-chain yet, so the music is untouched.
//! assert!((loudest() - 0.5).abs() < 0.01);
//!
//! // Wire the voice to the side-chain. It is not heard: the compressor only listens to it.
//! graph.connect(Wire::audio(Port::new(voice_key, voice_out), Port::new(ducker_key, side_chain)))?;
//! graph.commit()?;
//!
//! // The voice is at 0 dB, 20 dB over the threshold. At 4:1 the music drops by 15 dB.
//! assert!((loudest() - 0.5 * 0.178).abs() < 0.01);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! To even out loud and quiet:
//!
//! - [`Compressor`]: turns down what is over a level. Start here.
//! - [`UpwardCompressor`]: turns up what is under a level.
//! - [`Leveller`]: rides the volume slowly toward a target loudness.
//! - [`Multiband`]: a compressor for each of several frequency ranges.
//!
//! To widen the gap between loud and quiet:
//!
//! - [`Gate`]: silences what is under a level, such as hiss between words.
//! - [`Expander`]: a gentler gate.
//! - [`UpwardExpander`]: turns up what is over a level.
//! - [`TransientShaper`]: makes the start of each note stronger or weaker.
//!
//! To stop peaks:
//!
//! - [`Limiter`]: turns the volume down before a peak arrives.
//! - [`Brickwall`]: cuts the top off what is too loud.
//!
//! To move a filter by the level:
//!
//! - [`DynamicEq`]: turns one frequency range down or up when it gets loud.
//! - [`EnvelopeFilter`]: the "auto-wah".
//!
//! # Listening to another signal
//!
//! The signal a node measures is its *key*. [`Compressor`], [`Gate`], [`Expander`], the two upward
//! nodes and [`DynamicEq`] choose it with [`Key`]: the signal itself, or a side-chain.
//!
//! All of these but [`DynamicEq`] can also filter what they hear, with `with_key_filter`. See
//! [`KeyFilterKind`].
//!
//! # Changing a control
//!
//! Every control can be moved in two ways, which add up:
//!
//! - **By your program.** `new` returns the node and its knobs, a struct such as
//!   [`CompressorControls`]. Store a value in it from any thread. It never waits for the audio
//!   thread.
//! - **By a signal.** Each knob has a *control input* on the node, a mono audio input. What you
//!   wire to it, such as a slow wave, is added to the knob's value.
//!
//! How an input adds depends on the knob:
//!
//! | Knob | What 1.0 on its input does |
//! |---|---|
//! | a level, in dB | raises it by 1 dB |
//! | a time, a ratio or a frequency | doubles it |
//! | anything else | adds 1 in the knob's unit |
//!
//! A knob is limited to its range, listed on its struct. A signal can push past that range, as far
//! as the processing itself accepts. An input with nothing wired adds nothing, and a NaN or an
//! infinity on one is ignored.
//!
//! Knobs are read every 16 samples, counted from the first sample the graph plays. So the output is
//! the same, bit for bit, however the sound is cut into blocks ([`EnvelopeFilter`] has one
//! exception). Control inputs are mostly read at every sample; a node's page lists those that are
//! not.
//!
//! A new value does not always glide. Each page says which knobs do. A node added while the graph
//! is playing starts at its knobs' values, with no glide.
//!
//! No added gate, dynamic equalizer or upward compressor or expander starts with a lift already
//! in. A gate and a dynamic equalizer start where silence would have left them, but for a lift.
//! An upward compressor or expander starts at 0 dB. The attack brings a lift in, and a short one
//! does so within the first cycles of a sound.
//!
//! # Latency and resting
//!
//! Only [`Limiter`] has *latency* (a delay between input and output).
//!
//! A node whose input stays silent finishes what it was doing, such as a release, and then asks the
//! graph to stop calling it. Sound or a new knob value wakes it, and it plays as if it had been
//! called all along.
//!
//! "Silent" and "finished" are judged down to 120 dB below full scale (`Idle::FLOOR` of
//! `tutti-graph-idle`).
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Key`], [`KeyFilterKind`],
//!   [`Detection`] and the settings of `tutti-dsp-dynamics`.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-dynamics needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod brickwall;
mod compressor;
mod dynamic_eq;
mod envelope_filter;
mod gate;
mod key;
mod leveller;
mod limiter;
mod multiband;
mod transient;
mod upward;

pub use brickwall::{Brickwall, BrickwallControls};
pub use compressor::{
    Compressor, CompressorControls, CompressorControlsModulations, CompressorControlsValues,
};
pub use dynamic_eq::{DynamicEq, DynamicEqControls};
pub use envelope_filter::{EnvelopeFilter, EnvelopeFilterControls};
pub use gate::{Expander, ExpanderControls, Gate, GateControls};
pub use key::{
    Key, KeyFilterControls, KeyFilterControlsModulations, KeyFilterControlsValues, KeyFilterKind,
};
pub use leveller::{Leveller, LevellerControls};
pub use limiter::{Detection, Limiter, LimiterControls};
pub use multiband::{
    BandControls, BandControlsModulations, BandControlsValues, Multiband, MultibandControls,
    MultibandControlsModulations, MultibandControlsValues,
};
pub use transient::{TransientControls, TransientShaper};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The settings and errors of level detection this crate takes, re-exported.
pub use tutti_dsp_dynamics;
/// How much each channel counts in a [`Leveller`]'s loudness.
pub use tutti_dsp_dynamics::{ChannelWeight, ChannelWeights};
pub use tutti_dsp_dynamics::{
    DynamicMode, FilterResponse, Lookahead, TransientTime, TransientTimes, TransientTimesError,
};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
pub use upward::{UpwardCompressor, UpwardControls, UpwardExpander};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
