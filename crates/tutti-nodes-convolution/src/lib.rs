//! Convolution for an audio graph: play a sound through a recorded room, cabinet or filter.
//!
//! An *impulse response* is what something plays back when you feed it a single click: a room's
//! echoes, a guitar cabinet's colour. *Convolution* does the same to any sound. Each value of the
//! response is called a *tap*.
//!
//! An audio graph, from the crate `tutti-graph`, is made of *nodes* joined by wires. The nodes here
//! convolve their input with a response, and take a new one while they play.
//!
//! # Examples
//!
//! A 440 Hz tone goes through a response of one tap, which halves it. Then the response is replaced
//! while the tone plays:
//!
//! ```
//! use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
//! use tutti_nodes_convolution::tutti_buffers::{ChannelMap, Planes};
//! use tutti_nodes_convolution::tutti_units::{Amplitude, Hz, SampleRate};
//! use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, Swap};
//! use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
//!
//! // A response is built before it reaches the audio thread.
//! let response = |taps: &[f32]| {
//!     ImpulseResponse::new(&Planes::mono(taps), SampleRate::HZ_48000, Partitioning::default())
//! };
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The node goes into the graph, and you keep its controls.
//! let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
//! let (convolver, controls) =
//!     Convolver::<f32>::new(ChannelMap::MONO, response(&[0.5])?, Swap::default())?;
//!
//! let (tone_key, conv_key) = (NodeKey::new(1), NodeKey::new(2));
//! let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
//! let ports = graph.add(conv_key, convolver)?;
//! let [signal] = ports.audio_inputs().indices()?;
//! let [conv_out] = ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(conv_key, signal)))?;
//! graph.connect(Wire::audio(Port::new(conv_key, conv_out), speaker))?;
//! graph.commit()?;
//!
//! // On the audio thread.
//! let mut loudest = |frames| {
//!     let mut peak = 0.0f32;
//!     renderer.render(Samples::new(frames), |_, _, planes| {
//!         peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
//!     });
//!     peak
//! };
//! assert!((loudest(480) - 0.5).abs() < 0.01);
//!
//! // From any thread: a new response. The node crossfades to it over 50 ms, 2400 frames.
//! let set = controls.response.set(response(&[0.25])?)?;
//! loudest(2_880);
//! assert!((loudest(480) - 0.25).abs() < 0.01);
//! assert!(controls.response.running().generation.has_reached(set));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which node?
//!
//! - [`Convolver`]: each channel keeps to itself. For cabinets, filters and equalizers.
//! - [`MatrixConvolver`]: every input reaches every output. For true stereo, or headphones.
//! - For a room with a pre-delay and wet and dry levels, use `ConvolutionReverb` in
//!   `tutti-nodes-reverb`.
//!
//! # Building a response
//!
//! A response is built from the taps, the sample rate they were made at and a [`Partitioning`],
//! which says how the work is split. This computes transforms and allocates, so do it off the audio
//! thread.
//!
//! The graph must run at the response's rate. Nothing is resampled, and no gain is applied.
//!
//! By default the response is cut in pieces of 512 frames and the first is filtered directly, so
//! the node adds no delay. [`Head::Latent`] costs less and delays the sound by one piece.
//!
//! # Replacing a response
//!
//! [`ConvolverControls::response`] sets a new response while the node plays. The node crossfades to
//! it, and the audio thread neither allocates nor frees anything. See [`ResponseHandle`] for when a
//! response counts as applied and when old ones are freed.
//!
//! # Resting and skipping
//!
//! The *tail* is how long a node keeps sounding after its input stops, until it is 120 dB down.
//! Once the input has been silent that long the node reports idle and the graph may skip it. It
//! does not while it crossfades.
//!
//! A new response wakes it. A woken node moves on by the frames it missed, so skipping does not
//! change the output. A block with a NaN or an infinity in its input is passed on, and the node
//! then forgets what it heard.
//!
//! # Writing a node of your own
//!
//! [`ResponseSlot`], [`ResponseRunner`] and [`Lent`] are the parts these nodes are made of. Use
//! them to put a convolution inside another node, as the convolution reverb does.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`Head`], [`Partitioning`] and
//!   [`Swap`].
//!
//! The nodes need the standard library and 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-convolution needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod node;
mod response;
mod swap;

pub use node::{Convolver, ConvolverControls, MatrixConvolver};
pub use response::{
    Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, Response, ResponseError,
};
pub use swap::{Lent, RefusedResponse, ResponseHandle, ResponseRunner, ResponseSlot, Swap};
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// Why an impulse response is refused, and the float the convolvers need, re-exported.
pub use tutti_dsp_fir;
pub use tutti_dsp_fir::{
    ConvolveError, FftFloat, MatrixResponseError, PartitionedResponseError, ResponseRefused,
};
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The trait of [`ConvolverControls`], with which a session keeps the controls of any node,
/// re-exported.
pub use tutti_param;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

// An app sets a response from any thread, and a session shares the controls between threads.
const _: () = {
    const fn is_shared_by_threads<T: Send + Sync>() {}
    is_shared_by_threads::<ConvolverControls>();
    is_shared_by_threads::<ConvolverControls<MatrixImpulseResponse<f64>>>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
