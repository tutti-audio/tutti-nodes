//! Taps for the audio graph: record a signal, or read its events, outside the audio thread.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. A *tap* is a node with no output: it copies what is wired into it into a
//! queue, and your program reads the queue at its own pace. This is how you record.
//!
//! # Examples
//!
//! Record what a graph plays into memory. A 440 Hz tone goes to the speaker, and an [`AudioTap`]
//! beside it gets the same signal:
//!
//! ```
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//! use tutti_nodes_tap::tutti_buffers::PlanesBuf;
//! use tutti_nodes_tap::tutti_units::{Amplitude, Hz};
//! use tutti_nodes_tap::{AudioTap, Pull};
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The tap goes into the graph, and you keep its reader. Its queue holds one second.
//! let half = Amplitude::new(0.5).unwrap();
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), half);
//! let (tap, mut reader) = AudioTap::new(ChannelMap::MONO, Samples::new(48_000));
//!
//! let (tone_key, tap_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let [tap_in] = graph.add(tap_key, tap)?.audio_inputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//!
//! // Whatever feeds the speaker also feeds the tap.
//! let tone_out = Port::new(tone_key, tone_out);
//! graph.connect(Wire::audio(tone_out, speaker))?;
//! graph.connect(Wire::audio(tone_out, Port::new(tap_key, tap_in)))?;
//! graph.commit()?;
//!
//! let mut played = Vec::new();
//! let mut recording = Vec::new();
//! let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(480));
//! for _ in 0..10 {
//!     // On the audio thread: compute 10 ms.
//!     renderer.render(Samples::new(480), |_, _, planes| {
//!         played.extend_from_slice(planes.plane(0));
//!     });
//!     // On your thread: empty the queue.
//!     while let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) {
//!         recording.extend_from_slice(&buffer.as_planes().plane(0)[..span.frames.get()]);
//!     }
//! }
//!
//! // A tenth of a second, sample for sample what the speaker got.
//! assert_eq!(recording.len(), 4_800);
//! assert_eq!(recording, played);
//! assert_eq!(reader.losses().get(), 0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which tap?
//!
//! - To record sound, or to show its waveform, use [`AudioTap`].
//! - To get the notes and other *events* (timed MIDI messages) out of the graph, for example to
//!   send them to a synthesizer outside the computer, use [`EventTap`].
//!
//! For a level or loudness reading, a meter from `tutti-nodes-meter` does the measuring for you.
//!
//! # Reading a tap
//!
//! `new` returns the node and its *reader*. The node goes into the graph, and the reader goes to
//! the thread that will use the data. A call to the reader's `pull` returns at once with one of
//! three answers, a [`Pull`]: something, nothing yet, or the end.
//!
//! The queue has the size you give to `new`. The audio thread never waits for room: what does not
//! fit is dropped and counted in the reader's `losses`. Choose a queue longer than the longest
//! pause between your reads.
//!
//! Everything read is stamped with its *output frame*, the position of the sample in what the graph
//! plays. A recording therefore lines up with what was heard.
//!
//! [`AudioTapReader::pull`] gives the frames as they were recorded, a span at a time. For a
//! recording without holes, such as a file beside other tracks,
//! [`AudioTapReader::read_from`] gives the sound from one output frame on, with silence where the
//! tap has none. [`AudioTapReader::first_frame`] says which frame the oldest sound waiting is, to
//! start from. It only looks: who waits for sound to begin must still read, or the queue fills and
//! the newest sound is lost.
//!
//! A tap never rests, so a recording has no holes in its silences.
//!
//! The nodes need the standard library and 64-bit atomics.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-tap needs native 64-bit atomics: it hands audio and events to another \
     thread. There is no pure form of it: code on one thread reads its tutti-buffers \
     views itself."
);

mod audio;
mod event;
mod pull;

pub use audio::{AudioTap, AudioTapReader, MARKS, Span, TapRead};
pub use event::{EventTap, EventTapReader, TapEvent};
pub use pull::Pull;
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The `Notifier` with which the audio thread wakes your program, re-exported.
pub use tutti_rt_notify;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

// An app moves a reader to the thread that drains it.
const _: () = {
    const fn crosses_threads<T: Send>() {}
    crosses_threads::<AudioTapReader<f32>>();
    crosses_threads::<AudioTapReader<f64>>();
    crosses_threads::<EventTapReader>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
