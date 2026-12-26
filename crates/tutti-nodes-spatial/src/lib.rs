//! Placing sound in an audio graph: left and right, near and far, or all around the listener.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. The nodes here
//! decide where a sound comes from, and convert it from one set of channels to another.
//!
//! # Examples
//!
//! A mono 440 Hz tone is placed in stereo with a [`Panner`]. It starts hard left, and is then moved
//! to the middle while it plays:
//!
//! ```
//! use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_spatial::tutti_buffers::ChannelMap;
//! use tutti_nodes_spatial::tutti_units::{Amplitude, Hz, Pan};
//! use tutti_nodes_spatial::{PanLaw, Panner};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // A node comes with its knobs. The node goes into the graph, and you keep the knobs.
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (panner, knobs) = Panner::new(PanLaw::Sine, Pan::LEFT);
//!
//! // Add the two nodes and a stereo speaker pair, each under a key you choose.
//! let (tone_key, pan_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(pan_key, panner)?;
//! let [source, _control] = ports.audio_inputs().indices()?;
//! let [pair] = ports.audio_outputs().indices()?; // one port of two channels
//! let speakers = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
//!
//! // Wire them: tone to panner, panner to speakers.
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(pan_key, source)))?;
//! graph.connect(Wire::audio(Port::new(pan_key, pair), speakers))?;
//! graph.commit()?;
//!
//! // On the audio thread: the loudest sample of each speaker over 10 ms.
//! let mut loudest = || {
//!     let mut peak = [0.0f32; 2];
//!     renderer.render(Samples::new(480), |_, _, planes| {
//!         for (side, peak) in peak.iter_mut().enumerate() {
//!             *peak = planes.plane(side).iter().fold(*peak, |p, x| p.max(x.abs()));
//!         }
//!     });
//!     peak
//! };
//! let [left, right] = loudest();
//! assert!(left > 0.99 && right == 0.0);
//!
//! // From any thread: move it to the middle.
//! knobs.pan.store(Pan::default());
//! loudest(); // the sound glides over at the start of this one
//! let [left, right] = loudest();
//! assert!((left - 0.707).abs() < 0.01); // both 3 dB down
//! assert!((right - 0.707).abs() < 0.01);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! To place a mono source:
//!
//! - [`Panner`]: between a left and a right speaker.
//! - [`Vbap`]: at a direction, over any ring or dome of speakers.
//! - `Hrtf` (feature `fft`): at a direction, for headphones.
//! - [`AmbisonicEncoder`]: into an ambisonic field.
//! - [`Distance`]: far away or moving, with its delay, level and Doppler shift.
//!
//! To change a stereo pair:
//!
//! - [`Width`]: narrower or wider.
//! - [`MidSide`]: to *mid* (what both sides share) and *side* (how they differ), or back.
//! - [`Polarity`]: flip the sign of chosen channels.
//!
//! To change the set of channels:
//!
//! - [`Fold`]: such as 5.1 surround into stereo.
//! - [`AmbisonicRotator`] and [`AmbisonicDecoder`]: turn a field, or play it on speakers.
//!
//! # Ambisonics
//!
//! *Ambisonics* stores sound from all directions in channels that belong to no speaker. You encode
//! sources into it, turn it, and decode it for the speakers you have. The nodes use the AmbiX
//! convention, described on [`AmbisonicEncoder`].
//!
//! # Channel widths
//!
//! A node whose output has another number of channels than its input says so, and the graph refuses
//! a wire to a port of another width. Nothing is converted behind your back: where two widths
//! differ, place a [`Fold`].
//!
//! # Changing a control
//!
//! `new` returns the node and its knobs, a struct such as [`PannerControls`]. Store a value in it
//! from any thread. It never waits for the audio thread.
//!
//! Each knob also has a *control input* on the node, a mono audio input. What you wire to it is
//! added to the knob's value, in the knob's own unit. An input with nothing wired adds nothing, and
//! a NaN or an infinity there is ignored.
//!
//! Angles are in degrees, counter-clockwise from the front: 90 is to the left. A bearing that goes
//! past the back wraps round. A bearing or a roll is first limited to a full turn either way, -360
//! to 360 degrees.
//!
//! The node looks at its controls every [`GRID`] frames (16) and glides to a new value, so a change
//! does not click. The glide lasts 16 frames, except for [`Distance`]. With nothing on its control
//! inputs, a node may read its knobs only once a block, so a value stored then is heard from the
//! next block on.
//!
//! The output does not depend on how long the graph's blocks are.
//!
//! # Resting and skipping
//!
//! A node reports idle once its signal and control inputs are silent, and the graph may skip it.
//! [`Distance`] and `Hrtf` first wait for their *tail*, how long they keep sounding after the input
//! stops; the others have none.
//!
//! Skipping does not change the output. A woken node first moves its glide on by the frames it
//! missed. Storing a knob wakes it.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `fft` (off by default): `Hrtf`, the headphone renderer.
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Decoding`] and the settings of
//!   `tutti-dsp-spatial`.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-spatial needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod ambisonic_decoder;
mod ambisonic_encoder;
mod ambisonic_rotator;
mod angles;
mod distance;
mod error;
mod fan;
mod fold;
#[cfg(feature = "fft")]
mod hrtf;
mod mid_side;
mod panner;
mod polarity;
mod steer;
mod through;
mod vbap;
mod width;

pub use ambisonic_decoder::{AmbisonicDecoder, Decoding};
pub use ambisonic_encoder::{AmbisonicEncoder, AmbisonicEncoderControls};
pub use ambisonic_rotator::{AmbisonicRotator, AmbisonicRotatorControls};
pub use distance::{Distance, DistanceControls};
pub use error::{DecoderError, SpeakerCount};
pub use fold::Fold;
#[cfg(feature = "fft")]
pub use hrtf::{Hrtf, HrtfControls};
pub use mid_side::{Conversion, MidSide};
pub use panner::{Panner, PannerControls};
pub use polarity::{ChannelOutOfRange, Polarity};
pub use steer::GRID;
pub use vbap::{Vbap, VbapControls};
pub use width::{Width, WidthControls};

/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The float types a head-related filter works in, re-exported.
#[cfg(feature = "fft")]
pub use tutti_dsp_fir;
/// The speaker layouts, pan laws and head measurements this crate takes, re-exported.
pub use tutti_dsp_spatial;
pub use tutti_dsp_spatial::{
    AmbisonicFormatError, DistanceDesign, FoldError, FoldLevels, HarmonicsError, PanLaw,
    ReferenceDistance, SpeakerLayout, SpreadAngle,
};
#[cfg(feature = "fft")]
pub use tutti_dsp_spatial::{HrtfError, HrtfMeasurement, HrtfRateMismatch, HrtfSet};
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
