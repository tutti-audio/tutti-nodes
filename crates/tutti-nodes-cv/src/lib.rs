//! Turns MIDI into the signals of a modular synthesizer: gates, pitches and knobs.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. MIDI is how a keyboard says that a note was pressed: the note's number
//! (which key: 60 is middle C), its velocity (how hard it was struck) and its channel (one of
//! 16). The nodes here read such messages and put out plain signals that oscillators, filters and
//! envelopes can follow.
//!
//! # Examples
//!
//! A key is played into a graph, and its gate and pitch come out:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_cv::NoteToCv;
//! use tutti_nodes_cv::tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
//! use tutti_nodes_cv::tutti_ump::midi2::{ChannelVoice, Velocity};
//! use tutti_nodes_cv::tutti_ump::tutti_units::Frame;
//! use tutti_nodes_cv::tutti_ump::{Message, Ump};
//! use tutti_nodes_inlet::EventInlet;
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The inlet plays what you write into it. Note 69 is pitch 0.
//! let (inlet, mut keyboard) = EventInlet::new(16);
//! let notes = NoteToCv::mono(NoteNumber::new(69).unwrap());
//!
//! let (inlet_key, notes_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [events_out] = graph.add(inlet_key, inlet)?.event_outputs().indices()?;
//! let ports = graph.add(notes_key, notes)?;
//! let [events_in] = ports.event_inputs().indices()?;
//! let [gate, _trigger, pitch, _velocity] = ports.audio_outputs().indices()?;
//! let gate_out = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! let pitch_out = graph.add_output(NodeKey::new(4), ChannelMap::MONO)?;
//!
//! graph.connect(Wire::event(Port::new(inlet_key, events_out), Port::new(notes_key, events_in)))?;
//! graph.connect(Wire::audio(Port::new(notes_key, gate), gate_out))?;
//! graph.connect(Wire::audio(Port::new(notes_key, pitch), pitch_out))?;
//! graph.commit()?;
//!
//! // From any thread: press note 81, an octave above note 69.
//! let note = ChannelVoice::note_on(NoteNumber::new(81).unwrap(), Velocity::MAX);
//! keyboard.push(Frame::ZERO, Ump::from(Message::midi2(MidiChannel::MIN, note)))?;
//!
//! // On the audio thread.
//! let (mut up, mut octaves) = (0.0, 0.0);
//! renderer.render(Samples::new(64), |_, key, planes| {
//!     let last = planes.plane(0)[63];
//!     if key == NodeKey::new(3) { up = last } else { octaves = last }
//! });
//! assert_eq!((up, octaves), (1.0, 1.0)); // the gate is up, one octave above
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - [`NoteToCv`]: one note at a time, as gate, trigger, pitch and velocity.
//! - [`PolyToCv`]: several notes at once, each voice with its own signals.
//! - [`ControllersToCv`]: knobs, pitch wheel, pressure and per-note expression.
//!
//! # What they share
//!
//! Each node reads one Group (a cable of 16 channels), and every channel of it or only one,
//! chosen with `with_group` and `with_channel`. Every output changes at the frame of the message
//! that changes it. All of them also read standard System Exclusive messages such as master
//! tuning, Active Sensing and System Reset.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_buffers`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Signal`].
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-cv needs native 64-bit atomics: it is a graph node, whose controls \
     cross threads. The pure form of MIDI is tutti-midi-spec, whose messages and machines \
     need no atomics."
);

mod controllers_to_cv;
mod note_to_cv;
mod poly_to_cv;
mod voice;

pub use controllers_to_cv::{ControllersToCv, Signal, SignalError};
pub use note_to_cv::NoteToCv;
pub use poly_to_cv::{MAX_VOICES, PolyToCv, TooManyVoices};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// MIDI device numbers and tunings, re-exported.
pub use tutti_universal_sysex;
/// The settings of which voice plays which note, re-exported.
pub use tutti_voice_allocation;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
