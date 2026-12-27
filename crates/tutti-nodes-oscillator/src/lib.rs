//! Sound sources for the audio graph: tones, noise and chaos.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here make it: each has a mono output and no signal input.
//!
//! # Examples
//!
//! A 440 Hz tone goes to a speaker. Then a second oscillator, too slow to hear, is wired to the
//! tone's pitch and makes it trill:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::tutti_units::{Amplitude, Hz};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let half = Amplitude::new(0.5).unwrap();
//! let (tone, _knobs) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), half);
//!
//! // Add the tone and a speaker, each under a key you choose.
//! let tone_key = NodeKey::new(1);
//! let ports = graph.add(tone_key, tone)?;
//! let [pitch, _volume] = ports.audio_inputs().indices()?;
//! let [tone_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play one second, and count the cycles of the wave.
//! let mut cycles = || {
//!     let (mut last, mut count) = (0.0f32, 0);
//!     renderer.render(Samples::new(48_000), |_, _, planes| {
//!         for &sample in planes.plane(0) {
//!             count += u32::from(last > 0.0 && sample <= 0.0);
//!             last = sample;
//!         }
//!     });
//!     count
//! };
//! assert!(cycles().abs_diff(440) <= 1);
//!
//! // A square wave that swings from +1 to -1 once a second.
//! let (slow, _) = Oscillator::<f32>::new(OscillatorWave::Square, Hz::new(1.0), Amplitude::UNITY);
//! let slow_key = NodeKey::new(3);
//! let [slow_out] = graph.add(slow_key, slow)?.audio_outputs().indices()?;
//!
//! // On the pitch input, +1 is an octave up and -1 an octave down.
//! graph.connect(Wire::audio(Port::new(slow_key, slow_out), Port::new(tone_key, pitch)))?;
//! graph.commit()?;
//!
//! // Half a second at 880 Hz and half a second at 220 Hz.
//! assert!(cycles().abs_diff(550) <= 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! For a plain tone:
//!
//! - [`Oscillator`]: a sine, saw, square or triangle. Start here.
//! - [`PulseOscillator`]: a square whose high part you can widen or narrow.
//! - [`WavetableOscillator`]: replays waveforms you supply.
//!
//! For harsher, vintage sounds:
//!
//! - [`SyncedOscillator`]: *hard sync*, one oscillator restarting another.
//! - [`Oscillator::with_min_blep`] and [`SyncedOscillator::with_min_blep`]: saw and square smoothed
//!   with a table you build.
//!
//! For sounds without a fixed pitch:
//!
//! - [`Noise`]: hiss in five colours, the same every time for the same seed.
//! - [`Chaos`]: a simple rule that never quite repeats.
//!
//! # Changing a control
//!
//! Every node has controls, such as frequency and amplitude. Each can be moved in two ways, which
//! add up:
//!
//! - **By your program.** `new` returns the node and its knobs, a struct such as
//!   [`OscillatorControls`]. Store a value in it from any thread. It never waits for the audio
//!   thread.
//! - **By a signal.** Each control has a *control input* on the node, a mono audio input. What you
//!   wire to it, such as a slow wave, moves the knob's value.
//!
//! How an input moves the value depends on the control:
//!
//! | Control | What 1.0 on its input does |
//! |---|---|
//! | a frequency | raises it by one octave: the frequency doubles |
//! | an amplitude | raises it by 1 decibel |
//! | anything else | adds 1 to it |
//!
//! A control input is read at every sample, so it can move at audio speed. A fast signal on a
//! frequency input is *frequency modulation*. An input with nothing wired changes nothing, and a
//! NaN or an infinity on one is ignored.
//!
//! With nothing wired, a knob is read once in each block. Nothing smooths it: a new value is a
//! jump, which can click. For a volume that glides, follow the source with `Gain` of
//! `tutti-nodes-gain`.
//!
//! Because decibels multiply the amplitude, an amplitude of zero stays silent whatever its input
//! adds. To shape a note with an envelope (a volume curve over its life), use `Vca` of
//! `tutti-nodes-gain`.
//!
//! [`Chaos`] differs in one point: its coefficients are read every 16 samples.
//!
//! # Latency and silence
//!
//! No source has latency. Each starts its wave from the beginning when the graph first runs it,
//! and again when the node is prepared anew, as after a change of sample rate.
//!
//! At an amplitude of exactly zero, with nothing on the amplitude input, a source writes silence
//! and its wave stands still. The graph then stops calling it until a knob is written or that input
//! carries a signal.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `min-blep-design` (off by default): `design_min_blep_table`, which builds the table of a
//!   [`Oscillator::with_min_blep`].
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`ChaosSystem`] and the settings
//!   of the crates below.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-oscillator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod chaos;
#[cfg(feature = "min-blep-design")]
mod design;
mod noise;
mod oscillator;
mod pulse;
mod source;
mod synced;
mod wavetable;

pub use chaos::{Chaos, ChaosCoefficients, ChaosControls, ChaosReadings, ChaosSystem};
#[cfg(feature = "min-blep-design")]
pub use design::{MinBlepDesignError, design_min_blep_table};
pub use noise::{Noise, NoiseControls};
pub use oscillator::{Oscillator, OscillatorControls};
pub use pulse::{PulseControls, PulseOscillator};
pub use source::MAX_AMPLITUDE;
pub use synced::{SyncedControls, SyncedOscillator};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The chaotic systems and the ranges of their coefficients, re-exported.
pub use tutti_dsp_chaos;
pub use tutti_dsp_chaos::{
    Coefficient, Henon, HenonA, HenonB, Logistic, LogisticRate, Lorenz, Rossler, StepSize,
};
/// Why designing a MinBLEP table fails, re-exported.
#[cfg(feature = "min-blep-design")]
pub use tutti_dsp_fir;
#[cfg(feature = "min-blep-design")]
pub use tutti_dsp_fir::FirError;
/// The colours of noise, re-exported.
pub use tutti_dsp_noise;
pub use tutti_dsp_noise::NoiseColour;
/// The wave shapes and MinBLEP tables of the oscillators, re-exported.
pub use tutti_dsp_oscillator;
#[cfg(feature = "min-blep-design")]
pub use tutti_dsp_oscillator::MinBlepError;
pub use tutti_dsp_oscillator::{MinBlepTable, MinBlepWave, OscillatorWave};
/// The [`Wavetable`] a wavetable oscillator plays, re-exported.
pub use tutti_dsp_synthesis;
/// The length of a [`Wavetable`].
pub use tutti_dsp_synthesis::TableSize;
pub use tutti_dsp_synthesis::Wavetable;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
pub use wavetable::{WavetableControls, WavetableOscillator};

/// A wave and how its jumps and corners are rounded.
#[derive(Debug)]
pub(crate) enum SmoothedWave {
    /// By a short polynomial at each jump and corner.
    Polynomial(tutti_dsp_oscillator::OscillatorWave),
    /// By a stored step at each jump.
    Table(
        tutti_dsp_oscillator::MinBlepWave,
        std::sync::Arc<tutti_dsp_oscillator::MinBlepTable>,
    ),
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
