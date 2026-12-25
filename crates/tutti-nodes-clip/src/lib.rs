//! Audio played: a clip on the transport, over memory or over pages of a source, and a player
//! off it.
#![doc = include_str!("../README.md")]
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
mod streamed;
mod value;
mod wanted;

pub use error::ClipError;
pub use handle::{ClipHandle, StreamedClipHandle};
pub use level::ClipFade;
pub use node::Clip;
pub use player::{Player, PlayerHandle, PlayerValue};
pub use streamed::{
    ClipFeeder, Cover, Filled, Pin, StreamCapacity, StreamedClip, StreamedParts, Target,
};
pub use tutti_nodes_stream::{Fault, FeedError, SourcePanicked};
pub use value::{ClipAudio, ClipInterpolation, ClipMap, ClipValue, Streamed};

/// The cell a clip reads its transport from.
pub use arc_lend::Publisher;
/// The curves of a clip's fades.
pub use tutti_dsp_interpolation;
/// The layout of a clip's audio.
pub use tutti_dsp_sample;
/// The source a streamed clip reads, and what its feeder answers.
pub use tutti_nodes_stream;
/// Which [`set`](ClipHandle::set) a clip has applied.
pub use tutti_rt_seqlock::Generation;
/// The playback state a clip follows, and its time maps.
pub use tutti_timeline;
