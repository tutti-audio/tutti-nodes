#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "aiff")]
mod aiff;
mod convert;
mod error;
mod feeder;
#[cfg(feature = "flac")]
mod flac;
mod memory;
#[cfg(feature = "mp3")]
mod mp3;
mod open;
#[cfg(any(feature = "aiff", feature = "flac", feature = "wav"))]
mod pcm;
mod sink;
mod source;
mod voice;
#[cfg(feature = "vorbis")]
mod vorbis;
#[cfg(feature = "wav")]
mod wav;
#[cfg(feature = "wav")]
mod wav_sink;

#[cfg(feature = "aiff")]
pub use aiff::AiffSource;
pub use convert::{Conversion, DEFAULT_CHUNK};
pub use error::{Cause, ConversionError, ConversionFailure, RunError};
pub use feeder::{Fault, FeedError, Feeder, Filled, Pages, SourcePanicked, Wanted};
#[cfg(feature = "flac")]
pub use flac::FlacSource;
pub use memory::MemorySource;
#[cfg(feature = "mp3")]
pub use mp3::Mp3Source;
pub use open::OpenError;
pub use sink::ClipSink;
pub use source::ClipSource;
pub use voice::{VoiceFeeder, VoiceFilled, VoicePages, VoiceSource};
#[cfg(feature = "vorbis")]
pub use vorbis::VorbisSource;
#[cfg(feature = "wav")]
pub use wav::WavSource;
#[cfg(feature = "wav")]
pub use wav_sink::WavSink;

/// [`Sample`](rubato::Sample), the second bound of a [`Conversion`]'s float.
pub use rubato;
/// The decoder of AIFF files, whose errors [`AiffSource`] gives.
#[cfg(feature = "aiff")]
pub use tutti_aiff;
/// The pages, slots and load plan under [`Feeder`] and [`Pages`].
pub use tutti_dsp_paging;
/// [`FrameAccess`](tutti_dsp_sample::FrameAccess), which [`Pages::slots`] is read through.
pub use tutti_dsp_sample;
/// The decoder of FLAC files, whose errors [`FlacSource`] gives.
#[cfg(feature = "flac")]
pub use tutti_flac;
/// The decoder of MP3 files, whose errors [`Mp3Source`] gives.
#[cfg(feature = "mp3")]
pub use tutti_mp3;
/// The decoder of Ogg Vorbis files, whose errors [`VorbisSource`] gives.
#[cfg(feature = "vorbis")]
pub use tutti_vorbis;
/// The decoder of WAV files, whose errors [`WavSource`] gives.
#[cfg(feature = "wav")]
pub use tutti_wav;
