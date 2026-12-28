//! Inlets for the audio graph: bring sound and events in from outside it.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. An *inlet* is a node that plays what another part of your program hands it: a
//! decoder thread, a microphone, a network stream. That part is the *producer*. It writes into a
//! queue, and the graph plays from the other end.
//!
//! # Examples
//!
//! Samples written by a producer come out of the graph, one for one:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, SampleRate, Samples};
//! use tutti_nodes_inlet::Inlet;
//! use tutti_nodes_inlet::tutti_buffers::Interleaved;
//!
//! let parts = Graph::<f32>::builder().sample_rate(SampleRate::HZ_48000).build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The inlet goes into the graph, and you keep its writer. The queue holds 4096 samples.
//! let (inlet, mut writer) =
//!     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(4096), SampleRate::HZ_48000);
//! let inlet_key = NodeKey::new(1);
//! graph.add(inlet_key, inlet)?;
//! let speaker = NodeKey::new(2);
//! graph.add_output(speaker, ChannelMap::MONO)?;
//! graph.connect_audio(inlet_key, speaker)?;
//! graph.commit()?;
//!
//! // The producer's side: write some sound. This never waits.
//! writer.push(Interleaved::mono(&[0.25, 0.5, -0.5]))?;
//!
//! // The audio thread: play four samples. The queue has three, so the last one is silence.
//! let mut played = Vec::new();
//! renderer.render(Samples::new(4), |_, _, planes| played.extend_from_slice(planes.plane(0)));
//! assert_eq!(played, [0.25, 0.5, -0.5, 0.0]);
//! assert_eq!(writer.losses(), Samples::new(1));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which inlet?
//!
//! The question is whose *clock* sets the pace of the producer. A clock is what decides how long
//! one sample lasts, and two devices never agree exactly.
//!
//! - [`Inlet`] plays samples exactly as written. Take it when the producer keeps pace with the
//!   graph: it reads a file and waits when the queue is full, or it is timed by the same sound
//!   card.
//! - [`FollowingInlet`] takes it when the producer runs on its own clock, which *drifts* against
//!   the graph's: a second sound card, a microphone on another device, a stream from a network.
//!   It plays very slightly faster or slower to keep up, so the queue neither fills nor runs dry.
//! - [`EventInlet`] plays *events* (timed MIDI messages, such as the start of a note) rather than
//!   sound.
//!
//! # Writing into an inlet
//!
//! `new` returns the node and a *writer*. The node goes into the graph, and the writer goes to the
//! producer's thread. A call to `push` writes everything or nothing and returns at once. When the
//! queue is full it hands the samples back, so you can try again later.
//!
//! When an audio inlet runs out, it plays silence and counts the missing frames, which `losses` returns.
//!
//! Both audio inlets write for the sample rate of the graph. They do not convert between rates,
//! such as 44 100 Hz to 48 000 Hz.
//!
//! An [`EventInlet`] can have several writers, one for each source, such as two keyboards that play
//! one instrument. When one is unplugged, its writer ends its notes and the other's go on; see
//! [`EventInlet::with_writers`].
//!
//! To line up what you wrote with what was played, read [`InletPositions`].
//!
//! An inlet never rests: the queue could not wake it.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`LoopBandwidth`].
//!
//! The nodes need the standard library and 64-bit atomics.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-inlet needs native 64-bit atomics: it takes audio and events from \
     another thread. There is no pure form of it: code on one thread passes its \
     tutti-buffers views straight on."
);

mod controller;
mod error;
mod events;
mod follow;
mod inlet;
mod position;
mod ring;

pub use controller::{ClockRatio, FillController, LoopBandwidth};
pub use error::{InletError, PushError, WidthMismatch};
pub use events::{EventInlet, EventInletWriter};
pub use follow::{FollowReadings, FollowingInlet, OUTPUT_DELAY};
pub use inlet::Inlet;
pub use position::{InletPosition, InletPositions};
pub use ring::InletWriter;
/// The resampling crate: a [`FollowingInlet`]'s sample type also implements its
/// [`Sample`](rubato::Sample).
pub use rubato;
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

// An app moves a writer to its producer thread and reads the counts from any thread.
const _: () = {
    const fn crosses_threads<T: Send>() {}
    const fn shared_between_threads<T: Send + Sync>() {}
    crosses_threads::<InletWriter<f32>>();
    crosses_threads::<InletWriter<f64>>();
    crosses_threads::<EventInletWriter>();
    shared_between_threads::<FollowReadings>();
    shared_between_threads::<InletPositions>();
};

// An app compares what `prepare` refused and keys a set or a map with it.
const _: () = {
    const fn compared_and_hashed<T: Eq + core::hash::Hash>() {}
    compared_and_hashed::<InletError>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
