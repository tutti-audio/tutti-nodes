//! Volume controls for the audio graph: turn a signal up or down, fade it, mix it with others.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here change how loud it is.
//!
//! # Examples
//!
//! A 440 Hz tone goes through a volume control to a speaker. The volume is turned down while the
//! tone plays:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_gain::Gain;
//! use tutti_nodes_gain::tutti_units::{Amplitude, Db, Hz};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // A node comes with its knobs. The node goes into the graph, and you keep the knobs.
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (gain, volume) = Gain::new(ChannelMap::MONO, Db::new(-6.0));
//!
//! // Add the two nodes and a speaker, each under a key you choose.
//! let (tone_key, gain_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(gain_key, gain)?;
//! let [signal, _control] = ports.audio_inputs().indices()?;
//! let [gain_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! // Wire them: tone to gain, gain to speaker.
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(gain_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(gain_key, gain_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play 10 ms, and note the loudest sample.
//! let mut loudest = || {
//!     let mut peak = 0.0f32;
//!     renderer.render(Samples::new(480), |_, _, planes| {
//!         peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
//!     });
//!     peak
//! };
//! assert!((loudest() - 0.5).abs() < 0.01); // -6 dB is about one half
//!
//! // From any thread, at any time: turn it down.
//! volume.gain.store(Db::new(-20.0));
//! loudest(); // the volume glides at the start of this one
//! assert!((loudest() - 0.1).abs() < 0.01); // -20 dB is a tenth
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - [`Gain`]: a volume knob, in decibels.
//! - [`Mix`]: adds several signals, each at its own level.
//! - [`Crossfade`]: goes from one signal to another.
//! - [`Fade`]: fades a signal in or out over a length you choose.
//! - [`Vca`]: a signal sets the volume, such as the envelope of a note.
//!
//! # Changing a control
//!
//! Every node but [`Vca`] can be moved in two ways, which add up:
//!
//! - **By your program.** `new` returns the node and its knobs, a struct such as [`GainControls`].
//!   Store a value in it from any thread. It never waits for the audio thread.
//! - **By a signal.** Each knob has a *control input* on the node, a mono audio input. What you
//!   wire to it, such as a slow wave, is added to the knob's value, in the knob's own unit. An
//!   input with nothing wired adds nothing.
//!
//! The node looks at its controls every [`GRID`] frames (16) and glides to a new value in a
//! straight line, so a change does not click. The glide lasts [`GRID`] frames too, except in a
//! [`Fade`].
//!
//! With nothing on a control input, the knob is read once in each block, so a value stored while a
//! block is computed is heard from the next one on. A NaN or an infinity on a control input is
//! ignored.
//!
//! The points where a node looks are counted from the first frame the graph plays. So the output
//! is the same, bit for bit, whatever the block length.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`FadeLaw`].
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-gain needs native 64-bit atomics: it is a graph node, whose controls and \
     readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod crossfade;
mod fade;
mod gain;
mod mix;
mod scale;
mod vca;
mod weigh;

pub use crossfade::{Crossfade, CrossfadeControls};
pub use fade::{Fade, FadeControls};
pub use gain::{Gain, GainControls};
pub use mix::{Mix, MixControls};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The fade laws, re-exported.
pub use tutti_dsp_interpolation;
pub use tutti_dsp_interpolation::FadeLaw;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
pub use vca::Vca;
pub use weigh::GRID;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
