//! Reverb nodes for an audio graph: rooms, halls, plates and springs around a sound.
//!
//! *Reverb* is the wash of echoes a room adds to a sound. An audio graph, from the crate
//! `tutti-graph`, is made of *nodes* joined by wires, and each node here is one kind of reverb.
//!
//! A reverb here gives only the *wet* signal, the echoes. You mix it with the *dry* original in the
//! graph.
//!
//! # Examples
//!
//! A 440 Hz tone goes into a room. The *pre-delay*, a gap before the reverb starts, is set to a
//! tenth of a second, 4800 frames at 48 kHz:
//!
//! ```
//! use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_reverb::Freeverb;
//! use tutti_nodes_reverb::tutti_buffers::ChannelMap;
//! use tutti_nodes_reverb::tutti_units::{Amplitude, Hz, Seconds};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // A node comes with its knobs. The node goes into the graph, and you keep the knobs.
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (room, knobs) = Freeverb::new(ChannelMap::MONO);
//! knobs.pre_delay.store(Seconds::new(0.1));
//!
//! // Add the two nodes and a stereo speaker pair, each under a key you choose.
//! let (tone_key, room_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(room_key, room)?;
//! let [signal, ..] = ports.audio_inputs().indices::<6>()?; // then five control inputs
//! let [wet] = ports.audio_outputs().indices()?;
//! let speakers = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
//!
//! // Wire them: tone to reverb, reverb to speakers.
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(room_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(room_key, wet), speakers))?;
//! graph.commit()?;
//!
//! // On the audio thread: play, and note the loudest sample of the left speaker.
//! let mut loudest = |frames| {
//!     let mut peak = 0.0f32;
//!     renderer.render(Samples::new(frames), |_, _, planes| {
//!         peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
//!     });
//!     peak
//! };
//! assert_eq!(loudest(4_800), 0.0); // still in the pre-delay
//! assert!(loudest(4_800) > 0.0); // the room answers
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - [`Freeverb`]: a general-purpose room with two settings, size and damping. Start here.
//! - [`Fdn`]: halls where you choose how long the sound lasts for low, middle and high frequencies.
//! - [`Plate`]: the dense, smooth sound of a studio plate, a sheet of metal that rings.
//! - [`Spring`]: the chirping spring tank of a guitar amplifier.
//! - `ConvolutionReverb` (feature `fft`): a real room, from a recording of its echoes.
//! - `Shimmer` (feature `fft`): a tail that climbs in pitch.
//! - [`EarlyReflections`]: only the first few echoes, from a list you give.
//! - [`Decorrelator`]: spreads a mono sound across speakers without an audible echo.
//!
//! The signal processing of each is described in `tutti-dsp-reverb`.
//!
//! # Shared controls
//!
//! [`Freeverb`], [`Fdn`], [`Plate`], `ConvolutionReverb` and `Shimmer` take three controls besides
//! their own, and [`Spring`] takes all but the width:
//!
//! - **Pre-delay**, from 0 to [`MAX_PRE_DELAY`] (half a second).
//! - **Width** of a stereo output, from 0 (mono) through 1 (the reverb's own) to [`WIDTH_MAX`] (2).
//! - **Wet level** in decibels, from [`WET_MIN`] (silence) to [`WET_MAX`] (+24 dB), starting at 0.
//!
//! The pre-delay has room for 64 channels. A graph refuses a reverb of this kind with a wider input
//! when you add it.
//!
//! # Changing a control
//!
//! `new` returns the node and its knobs, a struct such as [`FreeverbControls`]. Store a value in it
//! from any thread. It never waits for the audio thread.
//!
//! Most knobs also have a *control input* on the node, a mono audio input. What you wire to it is
//! added to the knob's value: seconds to a time, decibels to a level, octaves to a frequency. An
//! input with nothing wired adds nothing.
//!
//! The node looks at its controls every [`GRID`] frames (16). The pre-delay then glides by at most
//! an eighth of a frame for each frame. The width and the wet level arrive in 16 frames, and the
//! reverb's own settings in about 20 ms. So a change does not click.
//!
//! The output does not depend on how long the graph's blocks are.
//!
//! # Resting and skipping
//!
//! The *tail* is how long a reverb keeps sounding after its input stops, until it is 120 dB down.
//! Once the input and the control inputs have been silent that long, the node reports idle and the
//! graph may skip it.
//!
//! Skipping does not change the output. A woken node first moves on by the frames it missed: its
//! glides, and the slow modulation some reverbs have. Storing a knob wakes it.
//!
//! A *frozen* reverb holds its sound forever and is never skipped.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `fft` (off by default): `ConvolutionReverb` and `Shimmer`.
//! - `serde` (off by default): `Serialize` and `Deserialize` for the settings of `tutti-dsp-reverb`
//!   and, with `fft`, of `tutti-dsp-stft`.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-reverb needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

#[cfg(feature = "fft")]
mod convolution;
mod decorrelator;
mod early;
mod fdn;
mod fixed;
mod freeverb;
mod plate;
#[cfg(feature = "fft")]
mod shimmer;
mod spring;
mod stage;

#[cfg(feature = "fft")]
pub use convolution::{ConvolutionReverb, ConvolutionReverbControls};
pub use decorrelator::Decorrelator;
pub use early::EarlyReflections;
pub use fdn::{Fdn, FdnControls, MAX_FDN_LINES};
pub use freeverb::{Freeverb, FreeverbControls};
pub use plate::{Plate, PlateControls};
#[cfg(feature = "fft")]
pub use shimmer::{Shimmer, ShimmerControls};
pub use spring::{Spring, SpringControls};
pub use stage::{GRID, MAX_PRE_DELAY, WET_MAX, WET_MIN, WIDTH_MAX};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The settings and errors of the reverb parts this crate takes, re-exported.
pub use tutti_dsp_reverb;
/// The sizes and layouts the reverbs are built from.
pub use tutti_dsp_reverb::{
    MaxDecay, SpringLayout, SpringLength, StageCount, Tap, VelvetDensity, VelvetLength,
};
/// The window and hop lengths of the frequency analysis, re-exported.
#[cfg(feature = "fft")]
pub use tutti_dsp_stft;
#[cfg(feature = "fft")]
pub use tutti_dsp_stft::{HopSize, PitchShift, WindowLength};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The impulse responses a `ConvolutionReverb` takes, re-exported.
#[cfg(feature = "fft")]
pub use tutti_nodes_convolution;
/// The impulse responses of a `ConvolutionReverb`, and how one replaces another.
#[cfg(feature = "fft")]
pub use tutti_nodes_convolution::{
    Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, Swap,
};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
