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
//! use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
//! use tutti_nodes_clip::tutti_buffers::AudioBuf;
//! use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
//! use tutti_nodes_clip::tutti_units::{Beat, Bpm, Frame, SampleRate};
//! use tutti_nodes_clip::{Clip, ClipConfig, TransportPublisher};
//!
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
//! // The node goes into the graph. You keep its controls, which say what it plays.
//! let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
//! let config = ClipConfig::new(Beat::new(1.0)); // the whole take, once, forward
//! let (clip, controls) = Clip::new(&transport, take, config)?;
//!
//! let key = NodeKey::new(1);
//! graph.add(key, clip)?;
//! let speaker = NodeKey::new(2);
//! graph.add_output(speaker, ChannelMap::MONO)?;
//! graph.connect_audio(key, speaker)?;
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
//! - To place a recording on the timeline, use [`Clip`].
//! - To listen to a sample or a take on its own, started by a signal and not by the song, use
//!   [`Player`].
//!
//! A clip is a [`ClipSound`], which is what it plays, and a [`ClipConfig`], which is where and
//! how:
//!
//! - The sound is audio in memory, or, with [`ClipSound::streamed`], a source that is read while
//!   it plays, such as a file too long to keep in memory.
//! - The config's [`ClipPitch`] says whether the pitch goes with the speed, as on tape, or stays
//!   (feature `fft`).
//!
//! # Reading a streamed sound
//!
//! There is nothing to run for it: a clip's reading is the
//! [background work](tutti_graph_node::BackgroundWork) of its node, which the graph puts in its
//! `WorkQueue`. Your program serves
//! that queue, on threads of its own or a slice at a time, and every streamed clip in the graph is
//! read. A graph that renders offline needs not even that: there a clip reads for itself.
//!
//! A source that fails is reported by the queue, under the node's key, and
//! [`ClipControls::fault`] says why until [`ClipControls::retry`] has the source opened again.
//!
//! # Changing what plays
//!
//! [`Clip::new`] returns [`ClipControls`], which you keep: clones of it may be held anywhere.
//! [`ClipControls::set`] gives the clip another config over the same sound, and
//! [`ClipControls::set_sound`] another sound, with its config. Both refuse what the clip cannot
//! play, with a [`ClipError`] that says why, give back what they were given and change nothing.
//! One of those reasons is [`ClipError::NeedsNewNode`]: a sound of another width, a streamed
//! sound in place of a loaded one or another way with the pitch needs a clip of its own. Both
//! return a [`Generation`], which [`ClipControls::running`] reaches once the clip plays what was
//! set.
//!
//! [`ClipControls::is_ready`] says whether all that the clip needs for where the transport is, or
//! is about to be, has been read. A program that starts a song or seeks waits for it, and goes on
//! rendering while it waits if it renders by hand. A loaded clip that follows the speed has
//! nothing to wait for.
//!
//! The audio must be at your program's sample rate. A streamed source at another rate is
//! converted as it is read. Convert loaded audio first with the `Conversion` of
//! [`tutti_stream`].
//!
//! # No clicks
//!
//! Nothing is cut hard. A stop, a start, a jump of the position and a new value each *crossfade*
//! (fade one sound out as the next comes in) over [`CLIP_FADE`] frames.
//!
//! # Many clips
//!
//! A clip is a node of its own. While the song plays, the graph skips one that is not about to
//! sound. A streamed clip is called again its lookahead before it sounds.
//!
//! `cargo bench -p tutti-nodes-clip --bench tracks -- <design> <workers>` measures 1 000 streamed
//! stereo clips, 20 of them sounding, against 20 readers, one a track.
//!
//! So a program with many thousands of clips keeps the list itself, and puts in the graph only
//! those near the playhead. A commit grows with the graph.
//!
//! # Programs to read
//!
//! - [`examples/play.rs`] plays, moves and fails clips, with a thread that serves the work queue.
//! - [`examples/many_clips.rs`] is that program, over a loop, a queued seek and a far one.
//! - [`examples/record.rs`] records a take, punched in and out over a loop, and places each pass as
//!   a clip.
//!
//! [`examples/play.rs`]: https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-clip/examples/play.rs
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
//! - `fft` (off by default): clips that keep their pitch, over a phase vocoder
//!   (`ClipPitch::Kept`).
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`ClipConfig`] and what it is
//!   made of, [`ClipFade`], [`ClipMap`], [`ClipPitch`], [`ClipInterpolation`] and, with `fft`,
//!   `VocoderSettings`, and for [`StreamCapacity`]. A program saves what names its sound beside
//!   the config.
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

mod check;
mod config;
mod controls;
mod error;
mod frame_source;
mod gain_envelope;
mod node;
mod place;
mod player;
mod processor;
mod reopening;
#[cfg(feature = "fft")]
mod settings;
mod source_spans;
mod streamed;
mod value;
#[cfg(feature = "fft")]
mod vocoded;
mod work;

pub use config::{ClipConfig, ClipFloat, ClipPitch, ClipSound};
pub use controls::{ClipControls, ClipLosses};
pub use error::{ClipError, ClipSourceError};
pub use gain_envelope::ClipFade;
pub use node::Clip;
pub use player::{Player, PlayerHandle, PlayerValue};
#[cfg(feature = "fft")]
pub use settings::VocoderSettings;
pub use streamed::StreamCapacity;
pub use value::{ClipAudio, ClipInterpolation, ClipMap};

/// The frames a clip goes on sounding for after what it plays ends.
///
/// That is its end, a jump or a stop of the transport, or a `set`, counted in output frames. It is
/// the same for every clip node.
///
/// A clip node taken out of the graph before a block has rendered these frames has its fade cut
/// short. So a program that removes clips it has no more use for keeps each this long past the last
/// frame it was played at.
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
/// What a clip follows: the program's transport, or a plugin host's.
pub use tutti_graph_controls::SetError;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// Plays, stops and moves through the song the synced nodes follow.
pub use tutti_graph_transport::TransportPublisher;
pub use tutti_graph_transport::{HostTransportWriter, TransportSource};
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The `Notifier` with which the audio thread wakes your program, re-exported.
pub use tutti_rt_notify;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// Which [`set`](ClipControls::set) a clip plays.
pub use tutti_rt_seqlock::Generation;
/// The sources a streamed sound is read from.
pub use tutti_stream;
/// The playback state a clip follows, and its time maps.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
