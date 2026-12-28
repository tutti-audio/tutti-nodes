//! Recorded audio for an audio graph: long files read a page at a time, and sample-rate conversion.
//!
//! Use this crate to play a recording that is too long to keep in memory, or to convert a file to
//! your program's sample rate. A *frame* is one sample for each channel, and the *sample rate* is
//! how many frames make one second.
//!
//! # It has no node
//!
//! A *node* is a part of an audio graph that makes or changes sound. This crate has none. It is
//! what the players are built on:
//!
//! - `tutti-nodes-clip` plays a long recording placed on a timeline (`Clip`, with
//!   `ClipSound::streamed`).
//! - `tutti-nodes-sfz` and `tutti-nodes-soundfont` play the samples of an instrument's notes.
//!
//! # Examples
//!
//! Ten seconds of audio are read a *page* (a fixed number of frames) at a time, only where they are
//! needed. One side loads pages and may wait for the disk. The other is the audio thread, which
//! only takes in what has arrived:
//!
//! ```
//! use std::num::NonZeroUsize;
//! use tutti_nodes_stream::tutti_buffers::AudioBuf;
//! use tutti_nodes_stream::tutti_dsp_sample::FrameAccess;
//! use tutti_nodes_stream::tutti_units::{SampleRate, Samples};
//! use tutti_nodes_stream::{Feeder, FillProgress, MemorySource, LoadRequest};
//!
//! // Frame `n` of this recording has the value `n`. In a program it is a file, such as a `WavSource`.
//! let audio: Vec<f32> = (0..480_000).map(|n| n as f32).collect();
//! let source = MemorySource::new(AudioBuf::from_mono(SampleRate::HZ_48000, &audio));
//!
//! // Pages of 4096 frames, and four slots to keep them in.
//! let page = NonZeroUsize::new(4096).unwrap();
//! let slots = NonZeroUsize::new(4).unwrap();
//! let (mut feeder, mut pages) = Feeder::<f32, _>::new(source, page, slots, 0)?;
//!
//! // Loading side: ask for the frames about to be played. Each call reads one page at most.
//! let soon = [Samples::new(0)..Samples::new(8192)];
//! while feeder.fill(&mut LoadRequest::new(&soon), &mut [])? == FillProgress::PageSent {}
//!
//! // Audio side: take in what has arrived, then read channel 0.
//! pages.drain();
//! assert_eq!(pages.slots().get(0, 5000), Some(5000.0));
//! assert_eq!(pages.slots().get(0, 100_000), None); // never asked for, so not loaded
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A player needs the audio at its own sample rate. A source at another rate can be read as it
//! plays, through [`ResampledSource`], or converted once, before:
//!
//! ```
//! use tutti_nodes_stream::tutti_buffers::{AudioBuf, Origin, SignalSpec};
//! use tutti_nodes_stream::{Conversion, MemorySource};
//! use tutti_nodes_stream::tutti_units::SampleRate;
//!
//! // A tenth of a second at 44.1 kHz becomes a tenth of a second at 48 kHz.
//! let file = AudioBuf::<f32>::from_mono(SampleRate::HZ_44100, &[0.0; 4_410]);
//! let spec = SignalSpec::new(file.spec().channels, SampleRate::HZ_48000);
//! let converted = Conversion::<f32, _, _>::new(
//!     MemorySource::new(file),
//!     AudioBuf::with_spec(spec, Origin::Guessed),
//! )?
//! .run()?;
//! assert_eq!(converted.frames().get(), 4_800);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which type?
//!
//! - To describe recorded audio that is read by position, implement [`ClipSource`].
//! - To use audio already in memory as a source, use [`MemorySource`].
//! - To open a file, use `WavSource`, `AiffSource`, `FlacSource`, `Mp3Source` or `VorbisSource`.
//! - To play a source too long for memory, use [`Feeder`] and [`Pages`].
//! - To load the samples of an instrument's notes, use [`VoiceFeeder`] and [`VoicePages`].
//! - To read a source at another sample rate as it is, use [`ResampledSource`].
//! - To convert a source to another sample rate, use [`Conversion`], which writes to a
//!   [`ClipSink`].
//!
//! # Files
//!
//! Your program opens the file and names its format. Nothing here opens a path or guesses a format.
//!
//! - Integer samples are read by *full scale*: the largest integer reads as about 1.0, as `f32` or
//!   `f64`.
//! - Float samples are not converted between widths. A 64-bit float file cannot be read as `f32`.
//! - A 32-bit float file cannot be read as `f64`.
//! - MP3 and Ogg Vorbis files are decoded in `f32`: a source of `f64` gives the same values.
//! - A file that does not state its length is refused ([`OpenError::NoLength`]).
//! - A file with a second part (another stream of a chain, or a change of rate or channels) is
//!   refused where the decoder reports one
//!   (`OpenError::LaterParts`).
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `wav`, `aiff`, `flac`, `mp3`, `vorbis` (all off by default): the source for that format.
//!   `wav` also gives `WavSink`, which writes converted audio to a file.
//! - `serde` (off by default): `Serialize` and `Deserialize` for the settings of the crates below
//!   that this one uses.
//!
//! The crate needs the standard library.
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
#[cfg(any(
    feature = "aiff",
    feature = "flac",
    feature = "mp3",
    feature = "vorbis",
    feature = "wav"
))]
mod pcm;
mod resampled;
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
pub use feeder::{Fault, FeedError, Feeder, FillProgress, LoadRequest, Pages, SourcePanicked};
#[cfg(feature = "flac")]
pub use flac::FlacSource;
pub use memory::MemorySource;
#[cfg(feature = "mp3")]
pub use mp3::Mp3Source;
pub use open::OpenError;
pub use resampled::ResampledSource;
pub use sink::ClipSink;
pub use source::ClipSource;
pub use voice::{
    VoiceFeeder, VoiceFillProgress, VoicePages, VoiceReadingHandle, VoiceReadingWork, VoiceSource,
};
#[cfg(feature = "vorbis")]
pub use vorbis::VorbisSource;
#[cfg(feature = "wav")]
pub use wav::WavSource;
#[cfg(feature = "wav")]
pub use wav_sink::WavSink;

/// The `Pod` trait a voice type of your own implements, re-exported.
pub use bytemuck;
/// The resampler, whose [`Sample`](rubato::Sample) trait a [`Conversion`]'s float implements.
pub use rubato;
/// The decoder of AIFF files, whose errors [`AiffSource`] gives.
#[cfg(feature = "aiff")]
pub use tutti_aiff;
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The pages, slots and load plan under [`Feeder`] and [`Pages`].
pub use tutti_dsp_paging;
/// The stretch of pages a voice reads.
pub use tutti_dsp_paging::Window;
/// [`FrameAccess`](tutti_dsp_sample::FrameAccess), which [`Pages::slots`] is read through.
pub use tutti_dsp_sample;
/// The decoder of FLAC files, whose errors [`FlacSource`] gives.
#[cfg(feature = "flac")]
pub use tutti_flac;
/// What a node's background work is made of, which [`VoiceReadingWork`] is, re-exported.
pub use tutti_graph_node;
/// The decoder of MP3 files, whose errors [`Mp3Source`] gives.
#[cfg(feature = "mp3")]
pub use tutti_mp3;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
/// The decoder of Ogg Vorbis files, whose errors [`VorbisSource`] gives.
#[cfg(feature = "vorbis")]
pub use tutti_vorbis;
/// The decoder of WAV files, whose errors [`WavSource`] gives.
#[cfg(feature = "wav")]
pub use tutti_wav;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
