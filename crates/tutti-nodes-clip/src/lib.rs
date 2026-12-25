//! Audio in memory, played: a clip on the transport and a player off it.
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
mod node;
mod place;
mod player;
mod processor;
mod value;

pub use error::ClipError;
pub use handle::ClipHandle;
pub use level::ClipFade;
pub use node::Clip;
pub use player::{Player, PlayerHandle, PlayerValue};
pub use value::{ClipAudio, ClipInterpolation, ClipMap, ClipValue};

/// The cell a clip reads its transport from.
pub use arc_lend::Publisher;
/// The curves of a clip's fades.
pub use tutti_dsp_interpolation;
/// The layout of a clip's audio.
pub use tutti_dsp_sample;
/// Which [`set`](ClipHandle::set) a clip has applied.
pub use tutti_rt_seqlock::Generation;
/// The playback state a clip follows, and its time maps.
pub use tutti_timeline;
