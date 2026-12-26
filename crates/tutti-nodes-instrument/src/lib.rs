//! Play notes in an audio graph: MIDI goes in, a synthesizer's sound comes out in stereo.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. The node here
//! is an instrument. It takes MIDI messages in, such as "key 69 went down" (a *Note On*), and makes
//! the sound of the notes.
//!
//! Each sounding note has a *voice* of its own, so an instrument can play chords. The crate brings
//! two synthesizer voices, and you can write your own.
//!
//! # Examples
//!
//! Send one Note On into a graph and hear A, 440 Hz. The messages come from your program through an
//! `EventInlet`, a node of the crate `tutti-nodes-inlet`:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_inlet::EventInlet;
//! use tutti_nodes_instrument::tutti_ump::midi1::channel_voice::{self, NoteNumber};
//! use tutti_nodes_instrument::tutti_ump::midi1::{MidiChannel, U7};
//! use tutti_nodes_instrument::tutti_ump::{Address, Group, Message, Ump};
//! use tutti_nodes_instrument::tutti_units::Frame;
//! use tutti_nodes_instrument::tutti_voice_allocation::VoiceConfig;
//! use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The inlet brings your messages into the graph. The instrument plays them.
//! let (inlet, mut midi) = EventInlet::new(16);
//! let (voice, _sound) = SynthVoice::new();
//! let (instrument, _volume) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
//!
//! let (inlet_key, instrument_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [midi_out] = graph.add(inlet_key, inlet)?.event_outputs().indices()?;
//! let ports = graph.add(instrument_key, instrument)?;
//! let [midi_in] = ports.event_inputs().indices()?;
//! // The first output is the notes. The other seven feed a reverb and a chorus.
//! let [notes, ..] = ports.audio_outputs().indices::<8>()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
//!
//! let from = Port::new(inlet_key, midi_out);
//! graph.connect(Wire::event(from, Port::new(instrument_key, midi_in)))?;
//! graph.connect(Wire::audio(Port::new(instrument_key, notes), speaker))?;
//! graph.commit()?;
//!
//! // Press A4 (key 69) at the first frame. A *frame* is one time step of audio.
//! let channel = Address { group: Group::MIN, channel: MidiChannel::new(0).unwrap() };
//! let (a4, velocity) = (NoteNumber::new(69).unwrap(), U7::new(100).unwrap());
//! let press = channel_voice::Message::note_on(a4, velocity);
//! midi.push(Frame::new(0), Ump::from(Message::midi1(channel, press)))?;
//!
//! // On the audio thread: compute one second.
//! let mut left = Vec::new();
//! renderer.render(Samples::new(48_000), |_, _, planes| left.extend_from_slice(planes.plane(0)));
//! let cycles = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
//! assert!((439..=441).contains(&cycles)); // 440 cycles in a second
//!
//! // Let the key go. The note fades over its release time and ends.
//! let lift = channel_voice::Message::note_off(a4, velocity);
//! midi.push(Frame::new(48_000), Ump::from(Message::midi1(channel, lift)))?;
//! left.clear();
//! renderer.render(Samples::new(24_000), |_, _, planes| left.extend_from_slice(planes.plane(0)));
//! assert!(left[12_000..].iter().all(|&x| x == 0.0));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which type should you use?
//!
//! - [`Instrument`] is the node. It decides which voice plays which note.
//! - [`SynthVoice`] is a small synthesizer: a sawtooth wave, a filter and an envelope.
//! - [`SubtractiveVoice`] is a larger one, with two oscillators, noise and a choice of filters.
//! - [`MelodicPatch`] starts one voice for each note.
//! - [`InstrumentVoice`] is the trait for a voice of your own.
//! - [`ChannelStrip`] gives such a voice the volume and pan controls of a MIDI channel.
//! - [`InstrumentPatch`] says which voices a note starts.
//!
//! To play recorded instruments instead, see the crates `tutti-nodes-soundfont` and
//! `tutti-nodes-sfz`.
//!
//! # Changing a control
//!
//! Each `new` returns the thing and its controls, such as [`SynthControls`]. Keep the controls, and
//! store a value in them from any thread. Storing never waits for the audio thread.
//!
//! A voice's controls move the notes that are sounding, mostly in a straight line over
//! [`GAIN_RAMP`], so they do not click. Each voice's page says when a change is heard.
//!
//! The instrument's own [`level`](InstrumentControls::level) does the same: it reaches a new value
//! in a straight line over [`GAIN_RAMP`], and with no note sounding it is there at once. A signal
//! wired to its control input is added in decibels, at every frame.
//!
//! A MIDI controller, such as the volume of a channel, is a message like a note. It acts from its
//! frame, and what it does is up to the voice.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for what a saved sound of a
//!   [`SubtractiveVoice`] names: [`Wave`], [`LfoShape`], [`SvfResponse`], [`LadderFilter`],
//!   [`LadderType`], [`LadderSaturation`], [`NoiseColour`], [`Unison`], and the rules of
//!   `tutti-voice-allocation`.
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-instrument needs native 64-bit atomics: it is a graph node, whose \
     controls cross threads. The pure forms are tutti-voice-allocation and the tutti-dsp \
     crates."
);

mod channel;
mod channel_ramps;
mod effects;
mod envelope;
mod instrument;
mod level;
mod modulation;
mod patch;
mod pitch;
mod played;
mod strip;
mod subtractive;
mod synth;
mod vibrato;
mod voice;

pub use channel::VoiceChannel;
pub use effects::EffectSettings;
pub use instrument::{
    CUT_FADE, GAIN_RAMP, Instrument, InstrumentControls, InstrumentReadings, MAX_LEVEL,
    REPLIES_PER_BLOCK,
};
pub use modulation::{Modulation, SoundControllers};
pub use patch::{InstrumentPatch, PatchReader, VoiceFeed};
pub use strip::ChannelStrip;
pub use subtractive::{
    EnvelopeControls, LadderCells, LadderFilter, LadderSaturation, LadderType, LfoShape,
    NoiseColour, SubtractiveControls, SubtractiveVoice, SvfCells, SvfFilter, SvfResponse, Unison,
    UnisonCopies, VoiceFilter, Wave,
};
pub use synth::{DAMP_TIME, LFO_RATE, MelodicPatch, SynthControls, SynthVoice};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The ladder filter settings of a subtractive voice, re-exported.
pub use tutti_dsp_analog_filter;
/// The colours of a subtractive voice's noise, re-exported.
pub use tutti_dsp_noise;
/// The unison settings of a subtractive voice, re-exported.
pub use tutti_dsp_oscillator;
/// The General MIDI settings, such as programs and controllers, re-exported.
pub use tutti_general_midi;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
/// MIDI device numbers and tunings, re-exported.
pub use tutti_universal_sysex;
/// The settings of which voice plays which note, re-exported.
pub use tutti_voice_allocation;
pub use voice::{InstrumentVoice, VoiceOutputs};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
