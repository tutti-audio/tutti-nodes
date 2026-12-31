//! Nodes that change MIDI: transpose it, filter it, arpeggiate it, echo it or send it on.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. These nodes
//! carry MIDI rather than sound: a note's *number* (which key: 60 is middle C), its *velocity* (how
//! hard it was struck) and its *channel* (one of 16). A message travels as a *Universal MIDI
//! Packet*, one to four 32-bit words.
//!
//! # Examples
//!
//! A key goes into a transposer and comes out an octave higher:
//!
//! ```
//! use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_inlet::EventInlet;
//! use tutti_nodes_midi::Transpose;
//! use tutti_nodes_midi::tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
//! use tutti_nodes_midi::tutti_ump::midi2::{ChannelVoice, Velocity};
//! use tutti_nodes_midi::tutti_ump::{Message, Ump};
//! use tutti_nodes_midi::tutti_units::{Frame, Semitones};
//! use tutti_nodes_tap::{EventTap, Pull, TapItem};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The inlet plays what you write into it, and the tap lets you read what arrives.
//! let (inlet, mut keyboard) = EventInlet::new(16);
//! let (up, _controls) = Transpose::new(Semitones::new(12.0));
//! let (tap, mut heard) = EventTap::<f32>::new(16);
//!
//! let keys = [NodeKey::new(1), NodeKey::new(2), NodeKey::new(3)];
//! let [from_inlet] = graph.add(keys[0], inlet)?.event_outputs().indices()?;
//! let ports = graph.add(keys[1], up)?;
//! let [into_up] = ports.event_inputs().indices()?;
//! let [from_up] = ports.event_outputs().indices()?;
//! let [into_tap] = graph.add(keys[2], tap)?.event_inputs().indices()?;
//!
//! graph.connect(Wire::event(Port::new(keys[0], from_inlet), Port::new(keys[1], into_up)))?;
//! graph.connect(Wire::event(Port::new(keys[1], from_up), Port::new(keys[2], into_tap)))?;
//! graph.commit()?;
//!
//! // From any thread: press middle C.
//! let middle_c = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::MAX);
//! keyboard.push(Frame::ZERO, Ump::from(Message::midi2(MidiChannel::MIN, middle_c)))?;
//!
//! // On the audio thread.
//! renderer.render(Samples::new(64), |_, _, _| {});
//!
//! let Pull::Ready(TapItem::Event(event)) = heard.pull() else { panic!("nothing came out") };
//! let (_address, note) = event.event.decode()?.started_note().unwrap();
//! assert_eq!(note.get(), 72); // an octave up
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! To change what you play:
//!
//! - [`Transpose`]: move notes up or down.
//! - [`ChannelMap`]: move them to another channel.
//! - [`MidiFilter`]: keep only some messages, such as one hand of a split.
//! - [`VelocityCurve`]: make the keyboard feel heavier or lighter.
//!
//! To make notes:
//!
//! - [`Arpeggiator`]: break up a chord, one note after another.
//! - [`NoteRepeat`]: strike the keys that are down, again and again.
//! - [`MidiDelay`]: echo notes.
//! - [`MidiClip`]: play a clip at its place in a song.
//!
//! To talk to other devices:
//!
//! - [`ToMidi1`] and [`ToMidi2`]: translate between the two versions of MIDI.
//! - [`ClockOut`]: send the song's beat.
//! - [`MtcOut`]: send the song's time code.
//!
//! # Settings
//!
//! A node's `new` returns the node and its controls (or its counts). Store a value in a control
//! from any thread. A setting that is not a number is a [`Setting`]: setting it allocates, so do
//! it off the audio thread. What a node lost is the `losses()` of its controls.
//!
//! Every node reads its settings at the start of each call. No node has a control input. A
//! [`MidiClip`] takes its notes and one config for where they are: [`MidiClipControls::set_notes`],
//! or [`MidiClipControls::set`] for the config alone.
//!
//! Every node but [`ToMidi1`] and [`ToMidi2`] keeps each packet in its version of MIDI.
//!
//! # Removing a node
//!
//! A node that sends notes asks the graph for one last call, so that no note is left sounding. When
//! a wire out of it is removed, what was on that wire gets a Note Off for each note sounding; a
//! removed node does the same for all. The Note Off uses the version of MIDI its Note On used.
//! Then the node lifts the sustain, sostenuto and Hold 2 pedals it sent and left down.
//! [`VelocityCurve`], [`ToMidi1`] and [`ToMidi2`] lift the other pedals and switches too (CC 64
//! to 69).
//! [`VelocityCurve`], [`ToMidi1`] and [`ToMidi2`] keep at most [`NOTES`] notes for this, unless
//! made `with_capacity`; a Note On past that is not sent, and counted. [`ClockOut`] sends a Stop
//! instead, and [`MtcOut`] the message that says time has stopped.
//!
//! A graph does not tell a node that it is bypassed. Send All Notes Off through it beforehand.
//!
//! # Following a transport
//!
//! A *transport* is the play, stop and position of a song, from the crate `tutti-timeline`. The
//! synced forms of [`Arpeggiator`], [`NoteRepeat`] and [`MidiDelay`], and [`MidiClip`],
//! [`ClockOut`] and [`MtcOut`], read one that you change through a [`TransportPublisher`].
//!
//! The transport must count frames at the graph's sample rate. `prepare` refuses another one with
//! [`TransportRateError`], and one published later is not followed, and counted. Each node's page
//! says what it does meanwhile.
//!
//! A change queued on the transport
//! ([`Transport::next_change`](tutti_timeline::Transport::next_change)) takes effect on its frame.
//! A change published after the node rendered that frame takes effect from the next one, skipping
//! a beat, and counts as lost. So give [`TransportPublisher::command`] the frames rendered, and
//! commit the graph with [`TransportPublisher::change_latency`].
//!
//! The nodes need the standard library and 64-bit atomics.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for the settings an app saves, each
//!   from the crate that has its type. Those are the settings of the arpeggiator and the other
//!   effects ([`tutti_midi_effects`]), [`MidiClipConfig`], [`Translation`], the [`Capacity`] of
//!   [`MidiClip::with_tuning`], the time code an [`MtcOut`] starts from, the units, and the tempo
//!   map and loop of [`tutti_timeline`]. The nodes and their controls have none: an app saves what
//!   it set. A [`ClipTimeline`] is saved as a MIDI Clip File, as [`MidiClipConfig`] shows, and the
//!   [`Modes`](tutti_general_midi::receiver::Modes) of [`MidiClip::with_modes`] are the
//!   instrument's, which says them again.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-midi needs native 64-bit atomics: it is a graph node, whose \
     controls and counts cross threads. The pure forms are tutti-midi-effects and the \
     machines of tutti-midi-spec."
);

mod arpeggiator;
mod channel_map;
mod clock;
mod clock_out;
mod events;
mod filter;
mod midi_clip;
mod midi_delay;
mod mtc_out;
mod note_repeat;
mod notes;
mod readings;
mod sent;
mod stepped;
mod to_midi1;
mod to_midi2;
mod transpose;
mod velocity;

/// The notes a node keeps at once, unless made with another number.
pub const NOTES: usize = 128;

/// The keys an [`Arpeggiator`] or a [`NoteRepeat`] keeps, unless made with another number.
pub const KEY_CAPACITY: usize = 32;

/// The events a [`MidiClip`] has room for in each largest block, unless made with another number.
pub const CLIP_EVENTS: u32 = 1024;

pub use arpeggiator::{Arpeggiator, ArpeggiatorControls};
pub use channel_map::{ChannelMap, ChannelMapControls};
pub use clock::{IntervalControl, StepControl};
pub use clock_out::{ClockOut, ClockOutLosses, ClockOutReadings};
pub use filter::{MidiFilter, MidiFilterControls};
pub use midi_clip::{MidiClip, MidiClipControls, MidiClipLosses};
pub use midi_delay::{ECHO_EVENTS, MidiDelay, MidiDelayControls};
pub use mtc_out::{MtcOut, MtcOutLosses, MtcOutReadings};
pub use note_repeat::{NoteRepeat, NoteRepeatControls};
pub use readings::{NoteLosses, SyncedNoteLosses};
pub use to_midi1::{ToMidi1, ToMidi1Losses, ToMidi1Readings};
pub use to_midi2::{ToMidi2, ToMidi2Readings};
pub use transpose::{Transpose, TransposeControls};
pub use velocity::{VelocityCurve, VelocityCurveControls};

/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The control inputs of a node, re-exported.
pub use tutti_graph_controls;
/// Why a config was not taken, which gives it back.
pub use tutti_graph_controls::SetError;
/// A value your program sets and a node takes, as in the controls of a node.
pub use tutti_graph_controls::Setting;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The transport a synced node follows, re-exported.
pub use tutti_graph_transport;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_graph_transport::TransportPublisher;
/// The transport a synced node reads, and why `prepare` refuses one.
pub use tutti_graph_transport::{TransportRateError, TransportSource};
/// The settings of the MIDI effects these nodes play, re-exported.
pub use tutti_midi_effects;
/// The General MIDI receiver a [`MidiClip`] reads its clip with, for the modes it is given.
pub use tutti_midi_effects::tutti_general_midi;
/// Clips and MIDI files, for a [`MidiClip`].
pub use tutti_midi_effects::tutti_midi_file;
/// The standard messages, with the time code an [`MtcOut`] starts from.
pub use tutti_midi_effects::tutti_universal_sysex;
/// The settings of the nodes.
pub use tutti_midi_effects::{
    ArpSettings, Capacity, ClipFileError, ClipTimeline, ClipTimelineError, Count, Exponent, Kind,
    MAX_OCTAVES, MAX_REPEATS, MIN_STEP, MidiClipConfig, MidiClipError, Pass, Pattern, Routes, Set,
    VelocityLaw,
};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
pub use tutti_timeline;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// How [`ToMidi1`] writes the smallest and the largest values.
pub use tutti_ump::translation::Translation;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
