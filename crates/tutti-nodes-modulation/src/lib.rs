//! Slow waves, envelopes and followers that move another node's controls while a sound plays.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. The nodes here
//! make *control signals*: signals that you do not hear, but wire into a control of another node.
//!
//! # Modulation or modulator?
//!
//! These two crates have similar names and do different jobs:
//!
//! - **`tutti-nodes-modulation`** (this crate) holds *sources*. They put out a control signal, and
//!   you decide which control it moves.
//! - **`tutti-nodes-modulator`** holds *effects*, such as a tremolo. Sound goes in, changed sound
//!   comes out, and the slow wave is built in.
//!
//! # Examples
//!
//! A slow wave turns the volume of a 440 Hz tone up and down. The slow wave is an *LFO*
//! (low-frequency oscillator), here a sine that repeats twice a second.
//!
//! The volume node, `Gain` from `tutti-nodes-gain`, has a *control input*: a signal wired to it is
//! added to its gain, in decibels. The LFO runs from -1 to 1, so a `Mix` with one input sets the
//! *depth* first, multiplying the wave by 6:
//!
//! ```text
//! tone ──────────────────────► volume ──► speaker
//! LFO ──► depth (times 6) ──►  (control input, in dB)
//! ```
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_gain::{Gain, Mix};
//! use tutti_nodes_modulation::tutti_units::{Amplitude, Db, Hz};
//! use tutti_nodes_modulation::{Lfo, LfoWave};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (lfo, _rate) = Lfo::<f32>::new(LfoWave::Sine, Hz::new(2.0));
//! let (depth, _) = Mix::new(
//!     ChannelMap::MONO,
//!     &[tutti_nodes_modulation::tutti_units::Gain::new(6.0)],
//! );
//! let (volume, _) = Gain::new(ChannelMap::MONO, Db::new(-6.0));
//!
//! // Add the four nodes and a speaker, each under a key you choose.
//! let [tone_key, lfo_key, depth_key, volume_key] = [1, 2, 3, 4].map(NodeKey::new);
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let [lfo_out] = graph.add(lfo_key, lfo)?.audio_outputs().indices()?;
//! let ports = graph.add(depth_key, depth)?;
//! let [depth_in, _] = ports.audio_inputs().indices()?;
//! let [depth_out] = ports.audio_outputs().indices()?;
//! let ports = graph.add(volume_key, volume)?;
//! let [signal, control] = ports.audio_inputs().indices()?;
//! let [volume_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(5), ChannelMap::MONO)?;
//!
//! // The sound: tone to volume, volume to speaker.
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(volume_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(volume_key, volume_out), speaker))?;
//! // The modulation: LFO to depth, depth to the volume's control input.
//! graph.connect(Wire::audio(Port::new(lfo_key, lfo_out), Port::new(depth_key, depth_in)))?;
//! graph.connect(Wire::audio(Port::new(depth_key, depth_out), Port::new(volume_key, control)))?;
//! graph.commit()?;
//!
//! // On the audio thread: play half a second, one cycle of the LFO, in blocks of 10 ms.
//! let mut peaks = Vec::new();
//! for _ in 0..50 {
//!     renderer.render(Samples::new(480), |_, _, planes| {
//!         peaks.push(planes.plane(0).iter().fold(0.0f32, |p, x| p.max(x.abs())));
//!     });
//! }
//! // A quarter of the way the gain is -6 + 6 = 0 dB: full size.
//! assert!((peaks[12] - 1.0).abs() < 0.02);
//! // Three quarters of the way it is -6 - 6 = -12 dB: a quarter of the size.
//! assert!((peaks[37] - 0.25).abs() < 0.01);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A filter is moved the same way. The cutoff input of `Svf`, from `tutti-nodes-filter`, counts in
//! octaves, so an LFO wired straight to it sweeps one octave each way with no depth node.
//!
//! # Which source?
//!
//! - [`Lfo`]: a repeating wave, at a rate in hertz or in time with a song ([`Lfo::synced`]).
//! - [`Envelope`]: the shape of a note, rising when a key goes down and falling when it comes up.
//! - [`EnvelopeFollower`]: how loud another signal is, for instance to duck music under a voice.
//! - [`Automation`]: a curve you drew over the beats of a song.
//! - [`AutomationRecorder`]: records a signal as such a curve.
//!
//! Each source node has one mono output. An `Envelope` usually goes into the `Vca` node of
//! `tutti-nodes-gain`, which lets a signal set the volume.
//!
//! # What a control input does
//!
//! The value on a control input is added to the value you set on the node, in the unit that control
//! counts in:
//!
//! | Control | A value of 1 on its input |
//! |---|---|
//! | a level or a depth | adds 1 |
//! | a time in seconds | adds 1 second |
//! | a gain | adds 1 decibel |
//! | a cutoff or a rate | adds 1 octave, which doubles it |
//!
//! The page of each node says which of these its inputs take. Nothing wired adds nothing. Put a
//! `Mix` with one input between the source and the control input to set the depth.
//!
//! # Changing a setting of a source
//!
//! `new` returns the node and its *knobs*, a struct such as [`LfoControls`]. Keep it, and store a
//! value from any thread. It never waits for the audio thread.
//!
//! The LFO and the follower look at their settings every [`GRID`] frames (16), counted from the
//! first frame the graph plays, so the output does not depend on the block length.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`LfoWave`], [`BreakpointCurve`],
//!   [`Law`] and [`EnvelopeCurve`], among the settings of the `tutti-dsp` crates used here.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-modulation needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod automation;
mod envelope;
mod follower;
mod lfo;
mod recorder;

pub use automation::{Automation, AutomationControls};
pub use envelope::{Envelope, EnvelopeControls, MAX_STAGE_TIME};
pub use follower::{EnvelopeFollower, EnvelopeFollowerControls};
pub use lfo::{Lfo, LfoControls, SyncedLfoControls};
pub use recorder::AutomationRecorder;
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The curves and breakpoints of automation and envelopes, re-exported.
pub use tutti_dsp_interpolation;
/// The range of a logarithmic curve.
pub use tutti_dsp_interpolation::Decades;
pub use tutti_dsp_interpolation::{
    Breakpoint, BreakpointCurve, BreakpointError, Curvature, Exponent, Law,
};
/// The wave shapes of an [`Lfo`], re-exported.
pub use tutti_dsp_oscillator;
pub use tutti_dsp_oscillator::LfoWave;
/// The width of an [`Lfo`]'s pulse wave.
pub use tutti_dsp_oscillator::PulseWidth;
/// The curve shapes of an [`Envelope`], re-exported.
pub use tutti_dsp_synthesis;
pub use tutti_dsp_synthesis::{EnvelopeCurve, EnvelopePace};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The control inputs of a node and the transport it follows, re-exported.
pub use tutti_nodes_control;
/// A value your program sets and a node takes, as in the controls of a node.
pub use tutti_nodes_control::Setting;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_nodes_control::TransportPublisher;
/// Why adding a synced node fails, where its transport comes from, and what it reports.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
/// The [`AudioTap`](tutti_nodes_tap::AudioTap) whose audio a recorder reads, re-exported.
pub use tutti_nodes_tap;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// The crate that says where a song is: playing or stopped, at which beat and tempo.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

/// How often, in frames, the sources look at their settings: every 16th frame.
///
/// The frames are counted from frame 0 of the graph's outputs, not from the start of each block.
pub const GRID: usize = 16;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
