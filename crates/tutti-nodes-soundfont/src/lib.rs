//! Play SoundFont instruments in an audio graph: MIDI notes go in, recorded sounds come out.
//!
//! A SoundFont is one file of recorded instruments, with rules for which recording each key plays.
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. The node here
//! loads a SoundFont and plays the MIDI messages wired into it, such as "key 69 went down" (a
//! *Note On*).
//!
//! # Examples
//!
//! Send one Note On into a graph and hear the note. The messages come from your program through an
//! `EventInlet`, a node of the crate `tutti-nodes-inlet`:
//!
//! ```
//! use std::sync::Arc;
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
//! use tutti_nodes_inlet::EventInlet;
//! use tutti_nodes_soundfont::{SoundFontConfig, soundfont_instrument};
//! use tutti_nodes_soundfont::tutti_soundfont::BankLoader;
//! use tutti_nodes_soundfont::tutti_ump::midi1::channel_voice::{self, NoteNumber};
//! use tutti_nodes_soundfont::tutti_ump::midi1::{MidiChannel, U7};
//! use tutti_nodes_soundfont::tutti_ump::{Address, Group, Message, Ump};
//! use tutti_nodes_soundfont::tutti_units::Frame;
//! # /// The bytes of an `.sf2` file with one preset: a square wave, 440 Hz on A4.
//! # fn square_wave_file() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
//! #     use tutti_nodes_soundfont::tutti_soundfont_file::{
//! #         Bank, Content, InfoText, Instrument, InstrumentZone, Name, Pcm, Preset, PresetZone,
//! #         Sample, SampleGenerators, SampleMode,
//! #     };
//! #     use tutti_nodes_soundfont::tutti_ump::midi1::channel_voice::NoteNumber;
//! #     let mut file = Bank::new(InfoText::new("Squares")?);
//! #     let points = (0..200).map(|n| if n % 100 < 50 { 8000 } else { -8000 }).collect::<Vec<i16>>();
//! #     let sample = file.push_sample(Sample {
//! #         name: Name::new("square")?,
//! #         content: Content::Pcm(Pcm::new(points)?.looped(50..150)?),
//! #         sample_rate: 44_000.try_into()?, // 100 points a cycle: 440 Hz
//! #         original_key: NoteNumber::new(69),
//! #         correction: 0,
//! #     })?;
//! #     let instrument = file.push_instrument(Instrument {
//! #         name: Name::new("square")?,
//! #         global: None,
//! #         zones: vec![InstrumentZone {
//! #             keys: None,
//! #             velocities: None,
//! #             generators: Default::default(),
//! #             sample_generators: SampleGenerators {
//! #                 mode: Some(SampleMode::Continuous),
//! #                 ..Default::default()
//! #             },
//! #             modulators: Vec::new(),
//! #             sample,
//! #         }],
//! #     })?;
//! #     let mut preset = Preset::new(Name::new("Square")?, 0, 0);
//! #     preset.zones.push(PresetZone {
//! #         keys: None,
//! #         velocities: None,
//! #         generators: Default::default(),
//! #         modulators: Vec::new(),
//! #         instrument,
//! #     });
//! #     file.push_preset(preset)?;
//! #     Ok(file.to_vec()?.0)
//! # }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Load the bytes of an .sf2 file. A program reads them with `std::fs::read`; here a
//! // hidden function makes a file with one square wave in it.
//! let bank = Arc::new(BankLoader::new(square_wave_file()?).run()?);
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The inlet brings your messages into the graph. The instrument plays them.
//! let (inlet, mut midi) = EventInlet::new(16);
//! let (instrument, _controls) = soundfont_instrument(SoundFontConfig::default(), bank);
//!
//! let (inlet_key, instrument_key) = (NodeKey::new(1), NodeKey::new(2));
//! graph.add(inlet_key, inlet)?;
//! graph.add(instrument_key, instrument)?;
//! let speaker = NodeKey::new(3);
//! graph.add_output(speaker, ChannelMap::STEREO)?;
//!
//! graph.connect_events(inlet_key, instrument_key)?;
//! // The first output is the notes, so it is the one wired. The other seven feed a reverb and a chorus.
//! graph.connect_audio(instrument_key, speaker)?;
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
//! assert!((439..=441).contains(&cycles)); // 440 cycles in a second
//! # Ok(())
//! # }
//! ```
//!
//! # What do you want to do?
//!
//! - To make the node, call [`soundfont_instrument`].
//! - To change the volume or the bank while it plays, keep its [`SoundFontControls`].
//! - To play a large file from disk, load it with `BankLoader::streamed`.
//! - To find which preset a channel plays, use [`preset`].
//! - To build your own instrument from the parts, use [`SoundFontPatch`] and [`SoundFontVoice`]
//!   with [`Instrument::new`].
//!
//! The node is an [`Instrument`], so its page lists the ports, the latency and the messages it
//! reads: a note starts at its own frame, with pedals, pitch bend, tuning and voice stealing. The
//! sound of a region follows SoundFont 2.04 as `tutti-soundfont` reads it.
//!
//! # Loading
//!
//! Load a bank off the audio thread with `tutti_soundfont::BankLoader`, from bytes your program has
//! read. Every instrument that plays it shares it.
//!
//! # Streaming from disk
//!
//! A bank loaded with `BankLoader::streamed` keeps only the start of each sample, and what its
//! loops need to sound at once, in memory. The node's background work reads the rest from the file
//! while the notes play. A graph hands you that work to run on threads of your own, with
//! `GraphParts::work_queue`; it also lets a newly set bank into the node and lets go of one no note
//! sounds:
//!
//! ```
//! use std::io::Cursor;
//! use std::sync::Arc;
//! use tutti_graph::{Graph, NodeKey};
//! use tutti_nodes_soundfont::{SoundFontConfig, StreamSettings, soundfont_instrument};
//! use tutti_nodes_soundfont::tutti_soundfont::BankLoader;
//! # /// The bytes of an `.sf2` file with one preset: a square wave, 440 Hz on A4.
//! # fn square_wave_file() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
//! #     use tutti_nodes_soundfont::tutti_soundfont_file::{
//! #         Bank, Content, InfoText, Instrument, InstrumentZone, Name, Pcm, Preset, PresetZone,
//! #         Sample, SampleGenerators, SampleMode,
//! #     };
//! #     use tutti_nodes_soundfont::tutti_ump::midi1::channel_voice::NoteNumber;
//! #     let mut file = Bank::new(InfoText::new("Squares")?);
//! #     let points = (0..200).map(|n| if n % 100 < 50 { 8000 } else { -8000 }).collect::<Vec<i16>>();
//! #     let sample = file.push_sample(Sample {
//! #         name: Name::new("square")?,
//! #         content: Content::Pcm(Pcm::new(points)?.looped(50..150)?),
//! #         sample_rate: 44_000.try_into()?, // 100 points a cycle: 440 Hz
//! #         original_key: NoteNumber::new(69),
//! #         correction: 0,
//! #     })?;
//! #     let instrument = file.push_instrument(Instrument {
//! #         name: Name::new("square")?,
//! #         global: None,
//! #         zones: vec![InstrumentZone {
//! #             keys: None,
//! #             velocities: None,
//! #             generators: Default::default(),
//! #             sample_generators: SampleGenerators {
//! #                 mode: Some(SampleMode::Continuous),
//! #                 ..Default::default()
//! #             },
//! #             modulators: Vec::new(),
//! #             sample,
//! #         }],
//! #     })?;
//! #     let mut preset = Preset::new(Name::new("Square")?, 0, 0);
//! #     preset.zones.push(PresetZone {
//! #         keys: None,
//! #         velocities: None,
//! #         generators: Default::default(),
//! #         modulators: Vec::new(),
//! #         instrument,
//! #     });
//! #     file.push_preset(preset)?;
//! #     Ok(file.to_vec()?.0)
//! # }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let file: Arc<[u8]> = square_wave_file()?.into();
//! // Each call opens the file again.
//! let open = move || Ok(Cursor::new(Arc::clone(&file)));
//! let bank = Arc::new(BankLoader::streamed(open, StreamSettings::default()).run()?);
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let work_queue = parts.work_queue.clone();
//! // `run` returns once the graph is dropped. It reports what fails to read.
//! let worker = std::thread::spawn(move || work_queue.run(|failure| eprintln!("{:?}: {}", failure.key(), failure.error())));
//!
//! let mut graph = parts.graph;
//! let (instrument, _controls) = soundfont_instrument(SoundFontConfig::default(), bank);
//! graph.add(NodeKey::new(1), instrument)?;
//! graph.commit()?;
//! # drop(graph);
//! # worker.join().map_err(|_| "the worker panicked")?;
//! # Ok(())
//! # }
//! ```
//!
//! # What the instrument does with General MIDI
//!
//! A [`SoundFontConfig`] is set for a General MIDI file as it comes: Channel 10 plays drums and
//! 64 voices can sound. Its [`VoiceConfig`](tutti_voice_allocation::VoiceConfig) says the rest.
//! Give its modes to what has to know, such as a clip player:
//!
//! ```
//! use tutti_nodes_soundfont::SoundFontConfig;
//! use tutti_nodes_soundfont::tutti_voice_allocation::Modes;
//!
//! let rules = SoundFontConfig::default().voices;
//! // The instrument you make with these settings acts on a General MIDI System On.
//! assert!(matches!(rules.modes(), Modes::GeneralMidiWithOwnStart(..)));
//! ```
//!
//! With no late page the output is exactly that of the bank loaded whole.
//!
//! A page that is late fades its voice to silence over 64 frames, and back once it arrives; the
//! voice keeps its time.
//! [`SoundFontLosses::missing`] counts the
//! frames. With the work never run, notes sound what is in memory and then silence.
//!
//! A file that fails silences only the voices that read it past memory. The work reports it once,
//! as a `WorkError` with the sample's name, whose source is a [`Fault`], and opens it again when
//! [`SoundFontControls::retry`] asks. A node prepared `Offline` reads for itself as it renders, so a
//! bounce has no work to run and is never late. It reports a file that fails as an error of the
//! node, the same `WorkError`. A compressed (SF3) bank is loaded whole.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `sf3` (off by default): decodes the Ogg Vorbis samples of a version 3 (SF3) bank when the bank
//!   is made. A sample that cannot be decoded is listed by `Bank::unusable_samples`, and a preset
//!   that uses it has no region for it. Without the feature a compressed sample is refused
//!   (`BankError::CompressedSample`).
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`SoundFontConfig`].
//!
//! The node needs the standard library and 64-bit atomics.
//!
//! "SoundFont" is a trademark registered to E-mu Systems, Inc.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-soundfont needs native 64-bit atomics: it is a graph node, whose \
     controls cross threads. The pure form is tutti-soundfont's voice."
);

mod banks;
mod config;
mod patch;
mod sound;
mod source;
mod stream;
mod voice;

use std::sync::Arc;

use tutti_nodes_instrument::Instrument;
use tutti_soundfont::Bank;

pub use banks::{BankReader, BankTable, BanksInUse, SoundFontControls, SoundFontLosses};
pub use config::SoundFontConfig;
pub use patch::{SoundFontPatch, preset};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The General MIDI settings, such as programs and controllers, re-exported.
pub use tutti_general_midi;
/// The control inputs of a node, re-exported.
pub use tutti_graph_controls;
/// What a patch is prepared with, and why preparing it fails, re-exported.
pub use tutti_graph_node;
/// The instrument a SoundFont patch plays in, and the traits it implements, re-exported.
pub use tutti_nodes_instrument;
/// How the reading of a streamed file fails, re-exported.
pub use tutti_nodes_stream;
pub use tutti_nodes_stream::Fault;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// The banks and presets of a SoundFont, re-exported.
pub use tutti_soundfont;
pub use tutti_soundfont::{Lead, LeadError, OpenSampleError, StreamSettings};
/// The names read from a SoundFont file, re-exported.
pub use tutti_soundfont_file;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
/// The settings of which voice plays which note, re-exported.
pub use tutti_voice_allocation;
pub use voice::SoundFontVoice;

/// An [`Instrument`] that plays a SoundFont bank.
///
/// See the [crate page](crate#examples) for an example, and [`Instrument`] for its ports.
pub type SoundFontInstrument = Instrument<SoundFontVoice, SoundFontPatch>;

/// Creates a node that plays `bank`, and its controls.
///
/// The controls move the node's level and give it another bank while it plays. `config` says how
/// many notes can sound at once and which channels play drums, among other things;
/// [`SoundFontConfig::default`] plays a General MIDI file.
///
/// It is [`Instrument::new`] with a [`SoundFontPatch`] of the bank and a [`SoundFontVoice`], with
/// [`VoiceConfig::exclusive_groups`](tutti_voice_allocation::VoiceConfig::exclusive_groups) turned
/// on, which a region's exclusive class needs (SoundFont 2.04 section 8.1.2, generator 57).
///
/// The percussion presets, of bank 128, sound on a Rhythm Channel. Channel 10 is one by default;
/// `config.voices.rhythm_channels`, a Bank Select of 78H on a switchable channel or a General MIDI
/// System On makes a channel one.
///
/// # Examples
///
/// See the [crate page](crate#examples), which loads a bank and plays it.
#[must_use]
pub fn soundfont_instrument(
    config: SoundFontConfig,
    bank: Arc<Bank>,
) -> (SoundFontInstrument, SoundFontControls) {
    let (patch, places, stream) = SoundFontPatch::new(Arc::clone(&bank));
    let (node, instrument) = Instrument::new(config.instrument(), patch, SoundFontVoice::new());
    let controls = SoundFontControls::new(instrument, places, stream, config, bank);
    (node, controls)
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
