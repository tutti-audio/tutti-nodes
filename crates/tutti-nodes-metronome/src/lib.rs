//! A metronome for the audio graph: a click on every beat of the song, and a count-in before it.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. The node here, a [`Metronome`], makes clicks.
//!
//! It follows a *transport*: the record of where the song is, whether it is playing, how fast (the
//! *tempo*) and how the beats group into bars (the *meter*). The crate `tutti-timeline` defines
//! it, and your program changes it through a
//! [`TransportPublisher`].
//!
//! # Examples
//!
//! A second of clicks at 120 beats per minute:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_metronome::tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_nodes_metronome::tutti_timeline::{Playback, Transport};
//! use tutti_nodes_metronome::tutti_units::{Beat, Bpm, Frame, SampleRate};
//! use tutti_nodes_metronome::{Metronome, TransportPublisher};
//!
//! // A song at 120 BPM in 4/4, playing from its start.
//! let song = Transport::new(
//!     TempoMap::constant(Bpm::new(120.0).unwrap()),
//!     Default::default(), // 4/4
//!     SampleRate::HZ_48000,
//!     Samples::new(512),
//! )
//! .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::new(0.0) })?;
//! let transport = TransportPublisher::new(song);
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! let (metronome, _controls) = Metronome::<f32>::new(transport.source());
//! let key = NodeKey::new(1);
//! let [out] = graph.add(key, metronome)?.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(key, out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread: play one second.
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(48_000), |_, _, planes| {
//!     heard.extend_from_slice(planes.plane(0));
//! });
//!
//! let peak = |from: usize, to: usize| heard[from..to].iter().fold(0.0f32, |p, x| p.max(x.abs()));
//! // A loud click on the first beat of the bar, a softer one half a second later.
//! assert!((peak(0, 1_440) - 1.0).abs() < 0.01);
//! assert!((peak(24_000, 25_440) - 0.7).abs() < 0.01);
//! // Between them, silence.
//! assert_eq!(peak(1_440, 24_000), 0.0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What you can change
//!
//! - How loud: the `level` in [`MetronomeControls`], in decibels.
//! - How the clicks sound: [`ClickControls`], given to
//!   [`Metronome::with_clicks`].
//! - Counting in before the song: a [`CountIn`].
//!
//! # Where the beats come from
//!
//! [`Metronome::new`] takes the [`source`](TransportPublisher::source) of a
//! [`TransportPublisher`], which you send a command when the tempo changes or the user presses
//! play. Inside a plugin, give it the source of a
//! `HostTransportWriter` from `tutti-nodes-control` instead, which follows the host.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`ClickControls`] and
//!   [`ClickTone`].
//!
//! The node needs the standard library and 64-bit atomics.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-metronome needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod beats;
mod count_in;
mod metronome;

pub use count_in::CountIn;
pub use metronome::{Metronome, MetronomeControls};

/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The sounds of the clicks, re-exported.
pub use tutti_dsp_synthesis;
/// The tones and lengths of the two clicks.
pub use tutti_dsp_synthesis::{ClickControls, ClickTone};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The control inputs of a node and the transport it follows, re-exported.
pub use tutti_nodes_control;
/// A value your program sets and a node takes, as in the controls of a node.
pub use tutti_nodes_control::Setting;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_nodes_control::TransportPublisher;
/// The transport a metronome follows, its readings and the error of a transport at another rate.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// The crate of the transport: tempo, meter and playback.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
