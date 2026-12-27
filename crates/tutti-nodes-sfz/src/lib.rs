//! Play SFZ instruments in an audio graph: MIDI notes go in, recorded sounds come out.
//!
//! An SFZ instrument is a text file beside a folder of recordings. The text says which recording
//! each key plays, and how. An audio graph, from the crate `tutti-graph`, is made of *nodes* joined
//! by wires. The node here plays the MIDI messages wired into it, such as "key 69 went down" (a
//! *Note On*).
//!
//! # Examples
//!
//! Send one Note On into a graph and hear the note. The messages come from your program through an
//! `EventInlet`, a node of the crate `tutti-nodes-inlet`. The one-line instrument here plays a tone
//! the crate makes itself, so it needs no recordings:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_inlet::EventInlet;
//! use tutti_nodes_sfz::tutti_ump::midi1::channel_voice::{self, NoteNumber};
//! use tutti_nodes_sfz::tutti_ump::midi1::{MidiChannel, U7};
//! use tutti_nodes_sfz::tutti_ump::{Address, Group, Message, Ump};
//! use tutti_nodes_sfz::tutti_units::Frame;
//! use tutti_nodes_sfz::{LoadSfz, SfzConfig, SfzNode};
//! # use tutti_nodes_sfz::tutti_sfz::SampleSource;
//! # use tutti_nodes_sfz::tutti_sfz_file::{Limits, NoIncludes, Text};
//! # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
//! # struct NoFiles;
//! # impl SampleSource for NoFiles {
//! #     type Reader<'a> = std::io::Empty;
//! #     type Error = std::io::Error;
//! #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
//! #         Err(std::io::ErrorKind::NotFound.into())
//! #     }
//! # }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Read the text and load the instrument. `NoFiles` is a hidden source of recordings:
//! // see "Loading your own files" below.
//! let text = b"<region> sample=*sine";
//! let sfz = tutti_nodes_sfz::tutti_sfz_file::parse(text, &mut NoIncludes, &Limits::default())?;
//! let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles).run()?;
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The inlet brings your messages into the graph. The instrument plays them.
//! let (inlet, mut midi) = EventInlet::new(16);
//! let (instrument, _handle) = SfzNode::new(loaded, SfzConfig::default());
//!
//! let (inlet_key, instrument_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [midi_out] = graph.add(inlet_key, inlet)?.event_outputs().indices()?;
//! let ports = graph.add(instrument_key, instrument)?;
//! let [midi_in] = ports.event_inputs().indices()?;
//! // The first output is the notes. The other four feed effects.
//! let [notes, ..] = ports.audio_outputs().indices::<5>()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
//!
//! let from = Port::new(inlet_key, midi_out);
//! graph.connect(Wire::event(from, Port::new(instrument_key, midi_in)))?;
//! graph.connect(Wire::audio(Port::new(instrument_key, notes), speaker))?;
//! graph.commit()?;
//!
//! // Press A4 (key 69) at the first frame. A *frame* is one time step of audio.
//! let channel = Address { group: Group::MIN, channel: MidiChannel::new(0).unwrap() };
//! let press = channel_voice::Message::note_on(NoteNumber::new(69).unwrap(), U7::new(100).unwrap());
//! midi.push(Frame::new(0), Ump::from(Message::midi1(channel, press)))?;
//!
//! // On the audio thread: compute one second.
//! let mut left = Vec::new();
//! renderer.render(Samples::new(48_000), |_, _, planes| left.extend_from_slice(planes.plane(0)));
//! let cycles = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
//! assert!((439..=441).contains(&cycles)); // A4 is 440 cycles a second
//! # Ok(())
//! # }
//! ```
//!
//! # What do you want to do?
//!
//! - To read an instrument's recordings, use [`LoadSfz`].
//! - To make the node, use [`SfzNode`] with an [`SfzConfig`].
//! - To change the volume, a controller or the instrument while it plays, keep its [`SfzHandle`].
//! - To play an instrument too large for memory, load it with [`LoadSfz::streamed`].
//! - To add the effects the file asks for, read [`LoadedSfz::effects`].
//!
//! Which regions (one recording with its settings) a note starts, releases and turns off, and how a
//! region sounds, are `tutti-sfz`'s. Its documentation says how the format is read. The node keeps
//! each channel's controllers and the voices.
//!
//! # Loading your own files
//!
//! Load off the audio thread, from text parsed with `tutti-sfz-file`. You say where the recordings
//! are by implementing `tutti_sfz::SampleSource`, here for a folder. Turn on the feature for the
//! file type, such as `decode-wav`:
//!
//! ```no_run
//! use std::fs::File;
//! use std::path::PathBuf;
//! use tutti_nodes_sfz::{LoadSfz, LoadedSfz};
//! use tutti_nodes_sfz::tutti_sfz::SampleSource;
//! use tutti_nodes_sfz::tutti_sfz_file::{Limits, NoIncludes, Text};
//!
//! struct Folder(PathBuf);
//!
//! impl SampleSource for Folder {
//!     type Reader<'a> = File;
//!     type Error = std::io::Error;
//!
//!     fn open(&self, path: &Text) -> Result<File, Self::Error> {
//!         File::open(self.0.join(path.to_string_lossy().as_ref()))
//!     }
//! }
//!
//! fn load(folder: PathBuf) -> Result<std::sync::Arc<LoadedSfz<f32>>, Box<dyn std::error::Error>> {
//!     let text = std::fs::read(folder.join("piano.sfz"))?;
//!     let sfz = tutti_nodes_sfz::tutti_sfz_file::parse(&text, &mut NoIncludes, &Limits::default())?;
//!     let loaded = LoadSfz::new(sfz, Folder(folder)).run()?;
//!     // A region whose recording could not be had or decoded is left out, and listed here.
//!     println!("{:?}", loaded.bank().skipped());
//!     Ok(loaded)
//! }
//! ```
//!
//! One loaded instrument is shared by every node that plays it.
//!
//! # Streaming from disk
//!
//! A load asked to stream ([`LoadSfz::streamed`]) keeps only the start of each recording, and what
//! its loops and offsets need to sound at once, in memory. The node's background work reads the
//! rest from the files while the notes play. A graph hands you that work to run on threads of your
//! own, with `GraphParts::work_queue`; it also lets a newly set instrument into the node and lets go of
//! one no note sounds:
//!
//! ```
//! use tutti_nodes_sfz::{LoadSfz, SfzConfig, SfzNode, StreamSettings};
//! # use tutti_nodes_sfz::tutti_sfz::SampleSource;
//! # use tutti_nodes_sfz::tutti_sfz_file::{Limits, NoIncludes, Text};
//! # #[derive(Clone)]
//! # struct NoFiles;
//! # impl SampleSource for NoFiles {
//! #     type Reader<'a> = std::io::Empty;
//! #     type Error = std::io::Error;
//! #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
//! #         Err(std::io::ErrorKind::NotFound.into())
//! #     }
//! # }
//! use tutti_graph::{Graph, NodeKey};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // The source must be `Clone`, so that the work can open its files again.
//! let sfz = tutti_nodes_sfz::tutti_sfz_file::parse(b"<region> sample=*sine", &mut NoIncludes, &Limits::default())?;
//! let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles)
//!     .streamed(StreamSettings::default())
//!     .run()?;
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let work_queue = parts.work_queue.clone();
//! // `run` returns once the graph is dropped. It reports what fails to read.
//! let worker = std::thread::spawn(move || work_queue.run(|key, error| eprintln!("{key:?}: {error}")));
//!
//! let mut graph = parts.graph;
//! let (instrument, _handle) = SfzNode::new(loaded, SfzConfig::default());
//! graph.add(NodeKey::new(1), instrument)?;
//! graph.commit()?;
//! # drop(graph);
//! # worker.join().map_err(|_| "the worker panicked")?;
//! # Ok(())
//! # }
//! ```
//!
//! With no late page the output is exactly that of the instrument loaded whole.
//!
//! A page that is late fades its voice to silence over 64 frames, and back once it arrives; the
//! voice keeps its time. [`SfzReadings::missing`] counts the frames. With the work never run, notes
//! sound what is in memory and then silence.
//!
//! A file that fails silences only the voices that read it past memory. The work reports it once, as
//! a `WorkError` with the file's path, whose source is a [`Fault`], and opens it again when
//! [`SfzHandle::retry`] asks. A node prepared `Offline` reads for itself as it renders, so a bounce
//! has no work to run and is never late.
//!
//! # Effects
//!
//! The node makes no effects. [`LoadedSfz::effects`] says what the file asks for after it, and you
//! wire them from other nodes. The `effects` example does this with a delay and a reverb, and moves
//! the delay's feedback with a controller.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `decode-wav`, `decode-aiff`, `decode-flac`, `decode-vorbis`, `decode-mp3` (none on by
//!   default): the recording formats a load decodes. A region whose recording cannot be decoded is
//!   left out and listed by `Bank::skipped`.
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`SfzConfig`] and its [`Outputs`].
//!
//! The node needs the standard library and 64-bit atomics.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-sfz needs native 64-bit atomics: it is a graph node, whose readings \
     cross threads. The pure form is tutti-sfz's selector and voice."
);

mod bus;
mod channel;
mod device;
mod effects;
mod load;
mod node;
mod pool;
mod processor;
mod room;
mod source;
mod stream;
mod version;

pub use effects::{EffectBus, EffectPlan};
pub use load::{LoadError, LoadSfz, LoadedSfz};
pub use node::{Outputs, SfzConfig, SfzHandle, SfzNode, SfzReadings};
pub use processor::{CUT_FADE, GAIN_RAMP, MAX_LEVEL};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The sample types a sampler plays through, re-exported.
pub use tutti_dsp_sample;
/// The modes and rules of General MIDI, re-exported.
pub use tutti_general_midi;
pub use tutti_general_midi::receiver::Modes;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The zones and layouts of MIDI Polyphonic Expression, re-exported.
pub use tutti_mpe;
/// The control inputs of a node and the transport it follows, re-exported.
pub use tutti_nodes_control;
pub use tutti_nodes_control::TransportSource;
/// How reading a recording fails, re-exported.
pub use tutti_nodes_stream;
pub use tutti_nodes_stream::Fault;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// Where an SFZ instrument's recordings come from, and why loading them fails, re-exported.
pub use tutti_sfz;
pub use tutti_sfz::ControllerError;
pub use tutti_sfz::{Lead, LeadError, OpenSampleError, SampleFileError, StreamSettings};
/// The parsed text of an SFZ instrument, re-exported.
pub use tutti_sfz_file;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
/// MIDI device numbers and tunings, re-exported.
pub use tutti_universal_sysex;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
