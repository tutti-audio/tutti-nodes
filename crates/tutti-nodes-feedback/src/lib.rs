//! Sends a signal back to an earlier point of an audio graph, to build a feedback loop.
//!
//! An audio graph is made of *nodes* joined by wires, and it refuses wires that form a circle. An
//! echo whose repeats pass through a filter needs one. This crate gives you the circle as two nodes
//! that no wire joins: a [`FeedbackSend`] takes a signal in, and a [`FeedbackReturn`] plays it a
//! fixed time later.
//!
//! # Examples
//!
//! A click that goes round the loop, and is heard each time (a *frame* is one sample of every
//! channel):
//!
//! ```
//! use tutti_graph::{
//!     AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
//!     PrepareError, Processor, Samples, Wire,
//! };
//! use tutti_nodes_feedback::feedback;
//!
//! /// One click: 1.0 on the first frame it plays, then silence.
//! struct Click;
//!
//! struct ClickProcessor {
//!     output: AudioOutput,
//!     done: bool,
//! }
//!
//! impl Node<f32> for Click {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         Ok((declaration, Box::new(ClickProcessor { output, done: false })))
//!     }
//! }
//!
//! impl Processor<f32> for ClickProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let (_, mut outputs) = io.audio();
//!         let mut output = outputs.get_mut(self.output);
//!         let samples = output.plane_mut(0);
//!         samples.fill(0.0);
//!         if !self.done {
//!             samples[0] = 1.0;
//!             self.done = true;
//!         }
//!     }
//! }
//!
//! let parts = Graph::<f32>::builder().build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // The two ends of the loop, 512 frames apart.
//! let (send, back) = feedback(ChannelMap::MONO, Samples::new(512))?;
//! let (click_key, send_key, back_key) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
//! let [click] = graph.add(click_key, Click)?.audio_outputs().indices()?;
//! let [send_in] = graph.add(send_key, send)?.audio_inputs().indices()?;
//! let [back_out] = graph.add(back_key, back)?.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(4), ChannelMap::MONO)?;
//!
//! // The click goes into the loop. What comes back is heard, and goes round again.
//! let into_send = Port::new(send_key, send_in);
//! graph.connect(Wire::audio(Port::new(click_key, click), into_send))?;
//! graph.connect(Wire::audio(Port::new(back_key, back_out), into_send))?;
//! graph.connect(Wire::audio(Port::new(back_key, back_out), speaker))?;
//! graph.commit()?; // both ends in one commit
//!
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(1536), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! let echoes: Vec<usize> = (0..heard.len()).filter(|&at| heard[at] != 0.0).collect();
//! assert_eq!(echoes, [512, 1024]); // an echo every 512 frames
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! This loop repeats forever. To make the echoes die away, put a node that turns the signal down,
//! such as the gain of `tutti-nodes-gain`, between the return and the send.
//!
//! # Which item do you need?
//!
//! - [`feedback`]: makes the two ends of a loop. Start here.
//! - [`FeedbackSend`] and [`FeedbackReturn`]: the two nodes.
//! - [`DelayTooLong`]: a delay [`feedback`] does not take, one over [`MAX_DELAY`].
//! - [`DelayShorterThanBlock`] and [`PreviousProcessorAlive`]: why a graph may refuse one.
//!
//! For a plain echo, with no other node inside the loop, the delay nodes of `tutti-nodes-delay` are
//! simpler.
//!
//! # The delay
//!
//! The delay is at least the longest block the graph computes (512 frames by default, about 11 ms
//! at 48 kHz). It does not count as latency, since it is meant to be heard.
//!
//! The output is the same, bit for bit, whichever end the graph runs first, or if it runs them at
//! once on two threads.
//!
//! The crate needs the standard library and 64-bit atomics.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-feedback needs native 64-bit atomics: its two halves share a ring \
     between a graph's threads. There is no pure form of it: a loop on one thread keeps \
     its own tutti-dsp-delay-line."
);

mod back;
mod ring;
mod send;

use ring::Ring;
use std::sync::Arc;
use tutti_buffers::{AtomicSample, ChannelMap, Float};
use tutti_units::Samples;

pub use back::FeedbackReturn;
pub use ring::{DelayShorterThanBlock, DelayTooLong, MAX_DELAY, PreviousProcessorAlive};
pub use send::FeedbackSend;
/// The channel layouts, sample types and blocks of audio this crate's API names, re-exported.
pub use tutti_buffers;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

/// Returns the two ends of a loop: a send, and a return that plays what the send got `delay` frames
/// earlier.
///
/// The return is silent for the first `delay` frames. Both ends have the channels of `map`. This
/// allocates the memory for the loop: twice `delay` frames of every channel.
///
/// # Keeping the two ends in step
///
/// The two ends must be called for the same blocks:
///
/// - Add them to the graph in one commit, and remove them together.
/// - An end that finds the other out of step does nothing for that block: the return writes
///   silence. The frames are counted in [`FeedbackSend::losses`]. The ends stay out of step until
///   both are prepared again.
///
/// A graph restarted with new settings prepares both again, once the old processors are dropped.
/// The loop then starts over, silent.
///
/// # Errors
///
/// Returns [`DelayTooLong`] if `delay` is longer than [`MAX_DELAY`].
///
/// `prepare` of either end fails with [`DelayShorterThanBlock`] if the graph's longest block is
/// longer than `delay`, and with [`PreviousProcessorAlive`] while the processor of its last
/// `prepare` is alive.
///
/// # Examples
///
/// Each end run alone, without a graph, with a delay of one block:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_feedback::feedback;
/// use tutti_units::{Frame, Samples};
///
/// let block = Samples::new(512);
/// let (mut send, mut back) = feedback::<f32>(ChannelMap::MONO, block)?;
/// let mut send = NodeRig::prepare(&mut send, RenderConfig::default())?;
/// let mut back = NodeRig::prepare(&mut back, RenderConfig::default())?;
/// let [input] = send.declaration().audio_inputs().indices()?;
/// let [output] = back.declaration().audio_outputs().indices()?;
/// let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///
/// // First block: 0.5 goes in, and silence comes out.
/// send.audio_input_mut(input).plane_mut(0).fill(0.5);
/// send.run(block, start)?;
/// back.run(block, start)?;
/// assert_eq!(back.audio_output(output).plane(0)[0], 0.0);
///
/// // Second block: the 0.5 comes out.
/// back.run(block, start)?;
/// assert_eq!(back.audio_output(output).plane(0)[0], 0.5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn feedback<F: Float + AtomicSample>(
    map: ChannelMap,
    delay: Samples,
) -> Result<(FeedbackSend<F>, FeedbackReturn<F>), DelayTooLong> {
    if delay > MAX_DELAY {
        return Err(DelayTooLong { delay });
    }
    let ring = Arc::new(Ring::new(map.channels().count(), delay.get()));
    Ok((
        FeedbackSend {
            ring: Arc::clone(&ring),
            map,
        },
        FeedbackReturn { ring, map },
    ))
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
