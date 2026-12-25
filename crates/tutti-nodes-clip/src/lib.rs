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
pub use handle::{ClipHandle, ClipReadings, StreamedClipHandle, StreamedClipReadings};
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
    StretchedClip, StretchedClipHandle, StretchedClipReadings, StretchedClipValue,
    StretchedStreamedClip, StretchedStreamedClipHandle, StretchedStreamedClipReadings,
    StretchedStreamedParts,
};
pub use tutti_nodes_stream::{Fault, FeedError, SourcePanicked};
pub use value::{ClipAudio, ClipInterpolation, ClipMap, ClipValue, Streamed};

/// The output frames a clip goes on sounding for, counted from the output frame at which what it
/// plays ends: its end, a jump or a stop of the transport, or a `set`. It is one figure for a
/// [`Clip`] and a [`StreamedClip`], and for the stretched clips of the `fft` feature. A clip node taken out of the graph before a block has rendered
/// these frames has its fade cut short, so an app that removes the clips it has no more use for
/// keeps each this long past the last frame it was wanted at.
pub const CLIP_FADE: tutti_units::Samples = tutti_dsp_splice::FADE_LENGTH;

/// The cell a clip reads its transport from.
pub use arc_lend::Publisher;
/// The curves of a clip's fades.
pub use tutti_dsp_interpolation;
/// The layout of a clip's audio.
pub use tutti_dsp_sample;
/// The window, hop and hop offset of a stretched clip's vocoder, and its transients.
#[cfg(feature = "fft")]
pub use tutti_dsp_stft;
/// The source a streamed clip reads, and what its feeder answers.
pub use tutti_nodes_stream;
/// Which [`set`](ClipHandle::set) a clip has applied.
pub use tutti_rt_seqlock::Generation;
/// The playback state a clip follows, and its time maps.
pub use tutti_timeline;
