//! Echo and movement effects for an audio graph: delay, chorus, flanger, vibrato and phaser.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound.
//!
//! The nodes here give only the *wet* signal: the echo or the moved copy. The *dry* signal is the
//! original, and you mix the two in the graph.
//!
//! # Examples
//!
//! A 440 Hz tone goes through a delay of 10 ms, which is 480 frames at 48 kHz. A *frame* is one
//! time step of audio, one sample for each channel.
//!
//! ```
//! use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_delay::tutti_buffers::ChannelMap;
//! use tutti_nodes_delay::tutti_units::{Amplitude, Feedback, Hz, Seconds};
//! use tutti_nodes_delay::{DelayTime, FeedbackDelay};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The tone, and a delay of 10 ms with no repeats.
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let longest = DelayTime::new(Seconds::new(1.0)).unwrap();
//! let (echo, _knobs) = FeedbackDelay::new(
//!     ChannelMap::MONO,
//!     longest,
//!     Seconds::new(0.01),
//!     Feedback::NEUTRAL,
//! )?;
//!
//! // Add the two nodes and a speaker, each under a key you choose.
//! let (tone_key, echo_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(echo_key, echo)?;
//! let [signal, _time, _feedback] = ports.audio_inputs().indices()?;
//! let [echo_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! // Wire them: tone to delay, delay to speaker.
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(echo_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(echo_key, echo_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play 10 ms at a time, and note the loudest sample.
//! let mut loudest = || {
//!     let mut peak = 0.0f32;
//!     renderer.render(Samples::new(480), |_, _, planes| {
//!         peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
//!     });
//!     peak
//! };
//! assert_eq!(loudest(), 0.0); // the tone has not come out yet
//! assert!(loudest() > 0.99); // here it is, 10 ms late
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # In time with a song
//!
//! A delay can be a note long instead of a number of seconds. It then follows the *transport*: the
//! tempo and play position of a song, from the crate `tutti-timeline`. You change it through a
//! [`TransportPublisher`].
//!
//! At 120 beats per minute a quarter note lasts half a second, 24000 frames:
//!
//! ```
//! use tutti_nodes_delay::tutti_buffers::ChannelMap;
//! use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_delay::tutti_music::NoteDuration;
//! use tutti_nodes_delay::tutti_timeline::Transport;
//! use tutti_nodes_delay::{DelayTime, FeedbackDelay, NoteTimes, TransportPublisher};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_delay::tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_nodes_delay::tutti_units::{Amplitude, Bpm, Feedback, Hz, SampleRate, Seconds};
//!
//! // The song: 120 BPM from start to end. You keep the publisher.
//! let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
//! let transport = TransportPublisher::new(Transport::new(
//!     tempo,
//!     Default::default(), // the meter: 4/4
//!     SampleRate::HZ_48000,
//!     Samples::new(512), // the graph's longest block
//! ));
//!
//! let (echo, _knobs) = FeedbackDelay::<f32>::synced(
//!     ChannelMap::MONO,
//!     DelayTime::new(Seconds::new(2.0)).unwrap(),
//!     &transport,
//!     NoteTimes::linked(NoteDuration::QUARTER),
//!     Feedback::new(0.5).unwrap(), // each repeat half as loud
//! )?;
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//! let (tone_key, echo_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(echo_key, echo)?;
//! let [signal, _feedback] = ports.audio_inputs().indices()?; // no time input
//! let [echo_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(echo_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(echo_key, echo_out), speaker))?;
//! graph.commit()?;
//!
//! let mut loudest = |frames| {
//!     let mut peak = 0.0f32;
//!     renderer.render(Samples::new(frames), |_, _, planes| {
//!         peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
//!     });
//!     peak
//! };
//! assert_eq!(loudest(24_000), 0.0); // one quarter note of silence
//! assert!(loudest(480) > 0.99); // then the first echo
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - [`FeedbackDelay`]: echoes, a time in seconds or a note apart.
//! - [`SweptDelay`]: a chorus (thicker, as of two players) or a flanger (a jet-like whoosh).
//! - [`Vibrato`]: a wavering pitch, set in cents (hundredths of a semitone).
//! - [`Phaser`]: a softer, swirling sweep that cuts moving notches out of the sound.
//!
//! The last three are driven by an *LFO* (low-frequency oscillator), a slow wave. Each of them can
//! also lock it to the transport, with its `synced` constructor.
//!
//! # Changing a control
//!
//! `new` returns the node and its knobs, a struct such as [`FeedbackDelayControls`]. Store a value
//! in it from any thread. It never waits for the audio thread.
//!
//! Each knob also has a *control input* on the node, a mono audio input. What you wire to it is
//! added to the knob's value, frame by frame and with no glide. A NaN or an infinity there is
//! ignored.
//!
//! A stored value is picked up at the node's next look at its knobs, every [`GRID`] frames (16). A
//! [`FeedbackDelay`] timed in seconds, with nothing on its inputs, looks once a block. Times then
//! glide and feedbacks ramp, so a change does not click.
//!
//! A delay time that moves bends the pitch of the echoes, as a tape does. A stored time moves by at
//! most an eighth of a frame for each frame.
//!
//! The output does not depend on how long the graph's blocks are.
//!
//! # Resting and skipping
//!
//! The *tail* is how long a node keeps sounding after its input stops. Once the tail is over, and
//! the control inputs are silent, the node reports idle and the graph may skip it. A tail here is
//! always finite.
//!
//! Skipping does not change the output. A node that is woken moves its ramps and its LFO on by the
//! frames it missed, so it plays as if it had been called all along. Storing a knob wakes it.
//!
//! # Following a transport
//!
//! A synced node refuses a transport that counts frames at another sample rate than the graph:
//! preparing it fails with a [`TransportRateError`]. A transport of the wrong rate published later
//! is not followed, and is counted in [`transport_losses`](TransportReadings::transport_losses).
//!
//! Meanwhile a sweep keeps its speed and a delay its last tempo. When a transport of the right rate
//! is published, a sweep goes back to the song with no click.
//!
//! A change you queue on the transport takes effect on its frame. Queue it for a frame no node has
//! computed yet: the frames rendered so far, plus the graph's output latency. A change that arrives
//! later is followed from the next frame, and is counted too.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`SyncedSweep`] and for the
//!   settings of `tutti-dsp-time-varying-delay` and `tutti-units`.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-delay needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod feedback;
mod phaser;
mod swept;
mod vibrato;

pub use feedback::{
    FeedbackDelay, FeedbackDelayControls, FeedbackDelayError, GRID, SyncedFeedbackDelayControls,
};
pub use phaser::{Phaser, PhaserControls, SyncedPhaserControls};
pub use swept::{SweptDelay, SweptDelayControls, SyncedSweep, SyncedSweptDelayControls};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// Delay times in seconds or in note lengths, and why one is refused, re-exported.
pub use tutti_dsp_delay_line;
/// The note lengths a [`NoteTimes`] is made of, re-exported.
pub use tutti_dsp_delay_line::tutti_music;
/// A delay time, in seconds or as note lengths.
pub use tutti_dsp_delay_line::{DelayTime, NoteTimes};
/// The sweep settings of the chorus, flanger and phaser, re-exported.
pub use tutti_dsp_time_varying_delay;
/// How far a swept delay or a phaser moves.
pub use tutti_dsp_time_varying_delay::{Sweep, SweepRange};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The control inputs of a node and the transport it follows, re-exported.
pub use tutti_nodes_control;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_nodes_control::TransportPublisher;
/// What a synced node is given its transport with, what it counts, and why it refuses one.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The crate that describes a song's transport: tempo, meter and play position.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
pub use vibrato::{SyncedVibratoControls, Vibrato, VibratoControls};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
