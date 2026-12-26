//! Filters for the audio graph: take highs or lows out of a sound, boost a band, or split it up.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. The nodes here
//! are *filters*: they change how loud each part of the spectrum is, from the deep lows to the high
//! hiss. The *cutoff* of a filter is the frequency, in hertz, where its effect starts.
//!
//! # Examples
//!
//! A *low-pass* filter keeps what is below its cutoff. Here it dulls a 10 kHz tone, and is then
//! opened while the tone plays:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_filter::tutti_units::{Amplitude, Hz, Q};
//! use tutti_nodes_filter::{Response, Svf};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(10_000.0), Amplitude::UNITY);
//! let (filter, controls) =
//!     Svf::new(ChannelMap::MONO, Response::LowPass, Hz::new(1_000.0), Q::BUTTERWORTH);
//!
//! let (tone_key, filter_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(filter_key, filter)?;
//! let [signal, _cutoff, _resonance] = ports.audio_inputs().indices()?;
//! let [out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(filter_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(filter_key, out), speaker))?;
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
//! loudest(); // the filter starts up
//! assert!(loudest() < 0.02); // ten times the cutoff: hardly anything is left
//!
//! // From any thread, at any time: open the filter.
//! controls.cutoff.store(Hz::new(20_000.0));
//! loudest();
//! assert!(loudest() > 0.9); // the tone is back
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! To sweep the cutoff with a slow wave, wire an LFO from `tutti-nodes-modulation` into the cutoff
//! input. It counts in octaves, so the sweep goes one octave each way.
//!
//! # Which node?
//!
//! To remove highs or lows:
//!
//! - [`Svf`]: the everyday filter. Also band-pass, notch and all-pass.
//! - [`Cut`]: a steeper, textbook filter of an order you choose.
//! - [`DcBlocker`]: removes a constant offset (*DC*) from a signal.
//!
//! For the sound of an analog synthesizer:
//!
//! - [`Ladder`]: the Moog ladder.
//! - [`DiodeLadder`]: the diode ladder.
//! - [`SallenKey`]: a two-pole filter, low-pass, band-pass or high-pass.
//!
//! To shape the tone:
//!
//! - [`EqBand`]: one band of an equalizer, a peak or a shelf.
//! - [`Bell`]: a peak that stays true close to the top of the spectrum.
//! - [`Tilt`]: brighter or darker with one knob.
//! - [`GraphicEq`]: ten or thirty-one sliders.
//!
//! And:
//!
//! - [`Crossover`]: splits a signal into two to six bands.
//! - [`Comb`]: adds a short echo, for hollow and metallic sounds.
//! - [`Slew`]: smooths a signal, such as a control signal that jumps.
//!
//! # Changing a control
//!
//! The knobs of a node can be moved while it plays, in two ways. What `new` takes besides them,
//! such as the channels or a mode, is fixed.
//!
//! - **By your program.** `new` returns the node and its knobs, a struct such as [`SvfControls`].
//!   Store a value in it from any thread. It never waits for the audio thread.
//! - **By a signal.** Each knob has a *control input*, a mono audio input. What you wire to it is
//!   added to the knob: in octaves for a frequency, and as a plain number for the rest (decibels
//!   for a gain). [`Slew`]'s times are moved in octaves. An input with nothing wired adds nothing.
//!
//! The nodes read their knobs every [`GRID`] frames (16), counted from the first frame the graph
//! plays, and glide to the new filter over the same length. [`Slew`]'s times and a [`Comb`]'s
//! damping change at once. So a turn of a knob does not click, and the output does not depend on
//! the block length. A NaN or an infinity on a control input is ignored. A node added while the
//! graph already plays starts at its knobs, with no glide.
//!
//! Most nodes read a control input at those same points only. [`Svf`] and [`Crossover`] read it
//! every 8 frames, for faster sweeps.
//!
//! # Ranges
//!
//! A frequency is limited to [`MIN_CUTOFF`] (20 Hz) up to 0.499 of the sample rate, and a drive to
//! [`MIN_DRIVE`] up to [`MAX_DRIVE`] (0 to 1000, or 60 dB). The node applies the limit when it
//! reads a value; the knob keeps what you wrote. No value of a knob makes a node fail.
//!
//! # Latency, tail and idle
//!
//! No node here delays its signal (no *latency*). A filter rings on for a while after its input
//! stops: that is its *tail*. Once its inputs are silent and the tail, to 120 dB down, is over,
//! the node rests, and writing a knob wakes it. A filter set to oscillate never rests.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Response`], [`BandShape`] and
//!   the designs of the `tutti-dsp` crates re-exported here.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-filter needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod analog;
mod bell;
mod comb;
mod crossover;
mod cut;
mod dc_blocker;
mod design;
mod diode;
mod eq;
mod eq_band;
mod graphic;
mod ladder;
mod runner;
mod sallen_key;
mod slew;
mod svf;
mod tilt;

pub use analog::AnalogControls;
pub use bell::Bell;
pub use comb::{Comb, CombControls, CombForm};
pub use crossover::{Crossover, CrossoverControls, SplitCountError};
pub use cut::{Cut, CutControls};
pub use dc_blocker::{DcBlocker, DcBlockerControls};
pub use design::{GRID, MIN_CUTOFF, Response};
pub use diode::{DiodeLadder, DiodeSaturation};
pub use eq::EqControls;
pub use eq_band::{BandShape, EqBand};
pub use graphic::{GraphicBands, GraphicControls, GraphicEq};
pub use ladder::{Ladder, LadderSaturation, LadderType};
pub use sallen_key::{SallenKey, SallenKeyMode, SallenKeySaturation};
pub use slew::{Slew, SlewControls};
pub use svf::{Svf, SvfControls};
pub use tilt::{Tilt, TiltControls};

/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The modes and saturation settings of the analog-style filters, re-exported.
pub use tutti_dsp_analog_filter;
pub use tutti_dsp_analog_filter::{MAX_DRIVE, MIN_DRIVE};
/// The forms of a [`Comb`] filter, re-exported.
pub use tutti_dsp_delay_line;
/// The designs of the cut filters and the graphic equalizer, re-exported.
pub use tutti_dsp_recursive_design;
pub use tutti_dsp_recursive_design::{
    CutAlignment, CutDesign, EllipticTolerances, FilterType, LinkwitzRileyOrder, Order,
    PassbandRipple, StopbandAttenuation,
};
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
