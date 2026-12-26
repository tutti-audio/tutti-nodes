//! Effects that change a sound with a moving wave: tremolo, auto-pan, ring modulation and
//! frequency shifting.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node here
//! takes sound in and puts changed sound out. The wave that changes it is built in.
//!
//! # Modulator or modulation?
//!
//! - **`tutti-nodes-modulator`** (this crate) holds *effects*: sound goes in, changed sound comes
//!   out.
//! - **`tutti-nodes-modulation`** holds *sources* of control signals, such as an envelope or an
//!   LFO. You do not hear them; you wire them into a control of another node.
//!
//! To make a tremolo, take [`Tremolo`]. To move some other control with a slow wave, such as a
//! filter's cutoff, take an LFO from `tutti-nodes-modulation`.
//!
//! # Examples
//!
//! A *tremolo* makes the volume pulse. Here a 440 Hz tone pulses twice a second, all the way down
//! to silence:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_modulator::tutti_units::{Amplitude, Bipolar, Hz};
//! use tutti_nodes_modulator::{LfoWave, Tremolo};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! // A sine wave at 2 Hz, with a depth of 1.
//! let (tremolo, _controls) =
//!     Tremolo::<f32>::new(ChannelMap::MONO, LfoWave::Sine, Hz::new(2.0), Bipolar::MAX);
//!
//! let (tone_key, tremolo_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(tremolo_key, tremolo)?;
//! let [signal, _rate, _depth] = ports.audio_inputs().indices()?;
//! let [out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(tremolo_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(tremolo_key, out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play half a second, in blocks of 10 ms.
//! let mut peaks = Vec::new();
//! for _ in 0..50 {
//!     renderer.render(Samples::new(480), |_, _, planes| {
//!         peaks.push(planes.plane(0).iter().fold(0.0f32, |p, x| p.max(x.abs())));
//!     });
//! }
//! assert!(peaks[12] > 0.99); // a quarter of the way: the crest of the wave
//! assert!(peaks[37] < 0.01); // three quarters: the trough, silent
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which effect?
//!
//! - [`Tremolo`]: the volume pulses.
//! - [`AutoPan`]: a stereo sound travels between left and right.
//! - [`RingModulator`]: multiplies the sound by a sine, for bell and robot tones.
//! - [`FrequencyShifter`]: moves every frequency by the same number of hertz.
//!
//! The tremolo and the auto-pan can also follow the beats of a song, with `synced`.
//!
//! # Changing a setting
//!
//! `new` returns the node and its *knobs*, a struct such as [`TremoloControls`]. Store a value in
//! it from any thread; it never waits for the audio thread.
//!
//! Each knob but `division` also has a *control input*, a mono audio input whose value is added to
//! the knob's: octaves for a rate or a carrier frequency, plain numbers for a depth or a shift in
//! hertz. Nothing wired adds nothing. A NaN or an infinity is ignored.
//!
//! The inputs are added at every frame, so a signal at audio rate works too. The knobs are read
//! every [`GRID`] frames (16), counted from the first frame the graph plays, so the output does
//! not depend on the block length. A node added while the graph already plays starts at its knobs,
//! with no glide.
//!
//! # Skipped blocks
//!
//! While its inputs are silent the graph may skip a node. The wave keeps counting all the same, so
//! the output is what it would have been.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`LfoWave`].
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-modulator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod auto_pan;
mod ring;
mod shifter;
mod tremolo;

pub use auto_pan::{AutoPan, AutoPanControls, SyncedAutoPanControls};
pub use ring::{RingModulator, RingModulatorControls};
pub use shifter::{FrequencyShifter, FrequencyShifterControls};
pub use tremolo::{SyncedTremoloControls, Tremolo, TremoloControls};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The wave shapes that move these effects, re-exported.
pub use tutti_dsp_oscillator;
pub use tutti_dsp_oscillator::LfoWave;
/// The width of a pulse wave.
pub use tutti_dsp_oscillator::PulseWidth;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The control inputs of a node and the transport it follows, re-exported.
pub use tutti_nodes_control;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_nodes_control::TransportPublisher;
/// Why adding a synced node fails, where its transport comes from, and what it reports.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The crate that says where a song is: playing or stopped, at which beat and tempo.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

/// How often, in frames, the effects read their knobs: every 16th frame.
///
/// The frames are counted from frame 0 of the graph's outputs. A control input is added at every
/// frame.
pub const GRID: usize = 16;

use tutti_units::{Hz, SampleRate};

/// Half the sample rate, the largest frequency a modulator is aimed at.
fn nyquist(rate: SampleRate) -> Hz {
    Hz::new(rate.get() / 2.0)
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
