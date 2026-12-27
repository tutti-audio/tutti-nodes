//! Plays recordings in an audio graph: clips placed on a timeline, and a preview player.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. A node makes
//! or changes sound. A *clip* is a piece of audio placed at a point of a song, and the *transport*
//! says whether the song plays, where it is and how fast. The nodes here play recorded audio.
//!
//! # Examples
//!
//! A recording of 100 *frames* (one sample for each channel) is placed on beat 1 of a song at 120
//! beats a minute, at 48 kHz. So it is heard from frame 24 000 on:
//!
//! ```
//! use std::sync::Arc;
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_clip::tutti_buffers::AudioBuf;
//! use tutti_nodes_clip::tutti_graph_node::RenderConfig;
//! use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
//! use tutti_nodes_clip::tutti_units::{Beat, Bpm, Frame, SampleRate};
//! use tutti_nodes_clip::{Clip, ClipAudio, ClipValue, TransportPublisher, SampleLayout};
//!
//! let config = RenderConfig::default(); // as the graph: 48 kHz
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // A song at 120 BPM that plays from beat 0.
//! let transport = Transport::new(
//!     TempoMap::constant(Bpm::new(120.0).unwrap()),
//!     Default::default(), // the meter, such as 4/4
//!     SampleRate::HZ_48000,
//!     Samples::new(512),
//! )
//! .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
//! let transport = TransportPublisher::new(transport);
//!
//! // The node goes into the graph. You keep the handle, which says what it plays.
//! let (clip, mut handle) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
//! let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
//! let layout = SampleLayout::new(take.frames())?; // the whole take, once, forward
//! handle.set(ClipValue::new(ClipAudio::Float(take), layout, Beat::new(1.0)))?;
//!
//! let key = NodeKey::new(1);
//! let [out] = graph.add(key, clip)?.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(key, out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread.
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(24_200), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert_eq!(heard[23_999], 0.0);
//! assert_eq!(heard[24_000], 0.5); // beat 1
//! assert_eq!(heard[24_099], 0.5); // the last frame of the take
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - To place audio that is in memory on the timeline, use [`Clip`].
//! - To play a file too long to keep in memory, use [`StreamedClip`]. Your program runs its
//!   [`ClipFeeder`], which reads the file while it plays.
//! - To change the speed and keep the pitch, use `StretchedClip` or `StretchedStreamedClip`
//!   (feature `fft`).
//! - To listen to a sample or a take on its own, started by a signal and not by the song, use
//!   [`Player`].
//!
//! # Setting what plays
//!
//! Each node comes with a *handle* (a `ClipHandle`, for instance) that stays in your program. Its
//! `set` takes a value such as a [`ClipValue`]: the audio, where it starts, and how it is read.
//!
//! `set` refuses what the node cannot play, with a [`ClipError`] that says why, and then changes
//! nothing. It returns a [`Generation`], a number that [`ClipHandle::applied`] reaches once the
//! node plays the new value.
//!
//! The audio must be at your program's sample rate. Convert it first with the `Conversion` of
//! [`tutti_nodes_stream`].
//!
//! # No clicks
//!
//! Nothing is cut hard. A stop, a start, a jump of the position and a new value each *crossfade*
//! (fade one sound out as the next comes in) over [`CLIP_FADE`] frames.
//!
//! # Many clips
//!
//! A clip is a node of its own. While the song plays, the graph skips one that is not about to
//! sound, at about 0.07 µs a block. A streamed clip is called again its lookahead before it sounds.
//!
//! `cargo bench -p tutti-nodes-clip --bench tracks -- <design> <workers>` measures 1 000 streamed
//! stereo clips, 20 of them sounding, against 20 readers, one a track. At blocks of 64 frames on
//! one 32-core machine and one thread: 111 µs a block against 39 µs, and 2.4 ms to add a clip and
//! commit against 0.04 ms.
//!
//! So a program with many thousands of clips keeps the list itself, and puts in the graph only
//! those near the playhead. A commit grows with the graph: about 2.4 ms with 1 000 streamed stereo
//! clips in it, 13 ms with 3 000 and 93 ms with 10 000 (`--bench tracks -- clips 0 <clips>`, the
//! same machine).
//!
//! # Programs to read
//!
//! - [`examples/many_clips.rs`] is that program, over a loop, a queued seek and a far one.
//! - [`examples/record.rs`] records a take, punched in and out over a loop, and places each pass as
//!   a clip.
//!
//! [`examples/many_clips.rs`]: https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-clip/examples/many_clips.rs
//! [`examples/record.rs`]: https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-clip/examples/record.rs
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `fft` (off by default): the stretched clips, over a phase vocoder.
//! - `serde` (off by default): `Serialize` and `Deserialize` for what a project saves of a clip:
//!   [`ClipFade`], [`ClipMap`], [`ClipInterpolation`], [`StreamCapacity`] and, without their audio,
//!   `ClipValue<F, Streamed>` and, with `fft`, `StretchedClipValue<F, Streamed>`.
//!
//! The crate needs the standard library and 64-bit atomics.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-clip needs native 64-bit atomics: it is a graph node, whose controls and \
     readings cross threads. There is no pure form of a node: the signal processing without the \
     graph is in the tutti-dsp crates."
);

mod error;
mod handle;
mod level;
mod material;
mod node;
mod place;
mod player;
mod processor;
#[cfg(feature = "fft")]
mod settings;
mod streamed;
#[cfg(feature = "fft")]
mod stretched;
mod value;
#[cfg(feature = "fft")]
mod vocoded;
mod wanted;

pub use error::ClipError;
pub use handle::{
    CheckedClipValue, ClipHandle, ClipReadings, StreamedClipHandle, StreamedClipReadings,
};
pub use level::ClipFade;
pub use node::Clip;
pub use player::{Player, PlayerHandle, PlayerValue};
#[cfg(feature = "fft")]
pub use settings::VocoderSettings;
pub use streamed::{
    ClipFeeder, Cover, Filled, Pin, StreamCapacity, StreamedClip, StreamedParts, Target,
};
#[cfg(feature = "fft")]
pub use stretched::{
    CheckedStretchedClipValue, StretchedClip, StretchedClipHandle, StretchedClipReadings,
    StretchedClipValue, StretchedStreamedClip, StretchedStreamedClipHandle,
    StretchedStreamedClipReadings, StretchedStreamedParts,
};
pub use tutti_nodes_stream::{Fault, FeedError, SourcePanicked};
pub use value::{ClipAudio, ClipInterpolation, ClipMap, ClipValue, Streamed};

/// The frames a clip goes on sounding for after what it plays ends.
///
/// That is its end, a jump or a stop of the transport, or a `set`, counted in output frames. It is
/// the same for every clip node.
///
/// A clip node taken out of the graph before a block has rendered these frames has its fade cut
/// short. So a program that removes clips it has no more use for keeps each this long past the last
/// frame it was wanted at.
pub const CLIP_FADE: tutti_units::Samples = tutti_dsp_splice::FADE_LENGTH;

/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The curves of a clip's fades.
pub use tutti_dsp_interpolation;
/// The shapes a clip's fade takes.
pub use tutti_dsp_interpolation::{Curvature, Decades, Exponent, FadeLaw, Law};
/// The layout of a clip's audio.
pub use tutti_dsp_sample;
/// Where a clip's audio is read: its direction, its loop and its speed.
pub use tutti_dsp_sample::{
    Crossfade, Direction, Loop, LoopMode, LoopType, ReadRate, SampleLayout,
};
/// The window, hop and hop offset of a stretched clip's vocoder, and its transients.
#[cfg(feature = "fft")]
pub use tutti_dsp_stft;
/// The settings of the time stretcher's frequency analysis.
#[cfg(feature = "fft")]
pub use tutti_dsp_stft::{
    ColaGeometry, HopOffset, HopSize, StftGeometry, StftWindow, Transients, WindowLength,
};
/// The windows the time stretcher's analysis can use.
#[cfg(feature = "fft")]
pub use tutti_dsp_window::{CosineWindow, KaiserBeta, KaiserWindow};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The transport a clip reads, to read only.
pub use tutti_nodes_control::PublishedTransport;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_nodes_control::TransportPublisher;
/// The source a streamed clip reads, and what its feeder answers.
pub use tutti_nodes_stream;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The `Notifier` with which the audio thread wakes your program, re-exported.
pub use tutti_rt_notify;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// Which [`set`](ClipHandle::set) a clip has applied.
pub use tutti_rt_seqlock::Generation;
/// The playback state a clip follows, and its time maps.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
