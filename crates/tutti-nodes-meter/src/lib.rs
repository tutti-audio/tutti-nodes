//! Meters for the audio graph: how loud a signal is, and how wide its stereo image is.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The nodes here only listen: they measure what is wired into them, and your
//! program reads the result from any thread.
//!
//! A meter has no output. Wire it beside the path you want to measure: one output can feed both a
//! speaker and any number of meters.
//!
//! # Examples
//!
//! A 440 Hz tone at half of full scale goes to a speaker, with a peak meter beside it:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_meter::tutti_units::{Amplitude, Frame, Hz};
//! use tutti_nodes_meter::{Level, LevelMeter};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The meter goes into the graph, and you keep its controls, which hold the readings.
//! let half = Amplitude::new(0.5).unwrap();
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), half);
//! let (meter, controls) = LevelMeter::new(ChannelMap::MONO, Level::Peak);
//!
//! // Add the two nodes and a speaker, each under a key you choose.
//! let (tone_key, meter_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let [signal, _time] = graph.add(meter_key, meter)?.audio_inputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! // The tone feeds both the speaker and the meter.
//! let tone_out = Port::new(tone_key, tone_out);
//! graph.connect(Wire::audio(tone_out, speaker))?;
//! graph.connect(Wire::audio(tone_out, Port::new(meter_key, signal)))?;
//! graph.commit()?;
//!
//! // On the audio thread: play 10 ms.
//! renderer.render(Samples::new(480), |_, _, _| {});
//!
//! // On any thread: read the meter. Half of full scale is -6.02 dB.
//! let reading = controls.readings.channel(0).unwrap();
//! assert!((reading.value().unwrap().get() + 6.02).abs() < 0.01);
//! // The reading says up to which sample it was measured.
//! assert_eq!(reading.frame(), Frame::new(480));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which meter?
//!
//! - [`LevelMeter`]: the level of each channel, as a *peak* (the largest sample) or as *RMS* (the
//!   average strength, closer to how loud it sounds).
//! - [`LoudnessMeter`]: loudness in LUFS, as broadcasters and streaming services ask for it.
//! - [`TruePeakMeter`]: the highest peak, including those that fall between two samples.
//! - [`StereoMeter`]: how alike the two channels of a stereo signal are, and which side is louder.
//!
//! # Reading a meter
//!
//! `new` returns the node and its controls, such as [`LevelControls`]. Their `readings` field is
//! what you read. Clones of it read the same meter.
//!
//! Each value comes as a [`Reading`]: the value and the *frame* it was measured up to. A frame is
//! the position of a sample in what the graph has played. A meter is often ahead of your ears, so
//! a display that must match the sound waits until that frame plays.
//!
//! Before the node has measured anything, the value is `None`. After that it is written once per
//! block (the run of samples the graph computes at a time), unless a meter's page says otherwise.
//! Reading never makes the audio thread wait.
//!
//! A meter never rests, even on silence. The frame of its reading keeps counting, so your program
//! can tell a quiet signal from a graph that has stopped.
//!
//! # Changing a control
//!
//! [`LevelMeter`] and [`StereoMeter`] have one control, the smoothing time: how slowly a reading
//! follows the signal. It can be moved in two ways, which add up:
//!
//! - **By your program.** Store a value in the `time` knob from any thread.
//! - **By a signal.** Wire it to the node's *control input*, a mono audio input. It is added to the
//!   knob's value, in seconds. With nothing wired it adds nothing, and a NaN or an infinity there
//!   is ignored.
//!
//! The meter looks at the time every 16 frames, counted from the first frame the graph plays. The
//! sum is limited to 0 up to [`MAX_TIME`]. There is no glide.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Level`].
//!
//! The nodes need the standard library and 64-bit atomics.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-meter needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod level;
mod loudness;
mod reading;
mod stereo;
mod true_peak;

pub use level::{
    Level, LevelControls, LevelMeter, LevelReadings, MAX_TIME, PEAK_FALL_TIME, RMS_TIME,
};
pub use loudness::{LoudnessControls, LoudnessMeter, LoudnessReadings};
pub use reading::{Reading, ReadingValue, Readout, Reset};
pub use stereo::{STEREO_TIME, StereoControls, StereoMeter, StereoReadings};
pub use true_peak::{TruePeakControls, TruePeakMeter, TruePeakReadings};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The settings and errors of level detection this crate takes, re-exported.
pub use tutti_dsp_dynamics;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

// A reading is taken, and a meter cleared, from any thread.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<Readout<tutti_units::Db>>();
    shared_between_threads::<Reset>();
    shared_between_threads::<LevelReadings>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
