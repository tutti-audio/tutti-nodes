//! The send half of a pair.

use crate::ring::{DelayShorterThanBlock, Half, Ring};
use std::sync::Arc;
use tutti_buffers::{AtomicSample, ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_rt_metrics::SharedCounter;
use tutti_units::Losses;

/// The way into a feedback loop: takes a signal, which the
/// [`FeedbackReturn`](crate::FeedbackReturn) plays later.
///
/// Make both with [`feedback`](crate::feedback), and add both to the graph in one commit.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`feedback`](crate::feedback) |
///
/// It has no output.
///
/// # Latency, tail and idle
///
/// It has no latency. It never reports idle: the return would then read frames nothing wrote.
///
/// # Examples
///
/// Run alone, the send soon finds that nothing is reading the loop:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_feedback::feedback;
/// use tutti_units::{Frame, Losses, Samples};
///
/// let (mut send, _back) = feedback::<f32>(ChannelMap::MONO, Samples::new(512));
/// let losses = send.losses();
/// let mut rig = NodeRig::prepare(&mut send, RenderConfig::default())?;
/// let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///
/// rig.run(Samples::new(64), start)?;
/// assert_eq!(losses.get(), Losses::ZERO);
/// rig.run(Samples::new(64), start)?; // the return is a block behind
/// assert_eq!(losses.get(), Losses::lost(64));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct FeedbackSend<F: Float + AtomicSample> {
    pub(crate) ring: Arc<Ring<F>>,
    pub(crate) map: ChannelMap,
}

impl<F: Float + AtomicSample> FeedbackSend<F> {
    /// Returns the count of frames lost because the two ends were out of step.
    ///
    /// Both ends add to the one count. It stays 0 while both are in the graph. Keep it before the
    /// node goes into the graph.
    ///
    /// See [`FeedbackSend`] for an example.
    #[must_use]
    pub fn losses(&self) -> SharedCounter<Losses> {
        self.ring.losses()
    }
}

impl<F: Float + AtomicSample> Node<F> for FeedbackSend<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        refuse_a_short_delay(&self.ring, cx.config())?;
        self.ring
            .restart(Half::Send)
            .map_err(PrepareError::failed)?;
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let processor = SendProcessor {
            ring: Arc::clone(&self.ring),
            signal,
            position: 0,
        };
        Ok((ports, Box::new(processor)))
    }
}

/// Refuses a configuration whose largest block is longer than the delay.
pub(crate) fn refuse_a_short_delay<F: Float + AtomicSample>(
    ring: &Ring<F>,
    config: &RenderConfig,
) -> Result<(), PrepareError> {
    let max_block = config.max_block().get();
    if ring.delay() < max_block {
        return Err(PrepareError::failed(DelayShorterThanBlock {
            delay: ring.delay(),
            max_block,
        }));
    }
    Ok(())
}

struct SendProcessor<F: Float + AtomicSample> {
    ring: Arc<Ring<F>>,
    signal: AudioInput,
    position: u64,
}

impl<F: Float + AtomicSample> Processor<F> for SendProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames().get();
        let (inputs, _) = io.audio();
        let signal = inputs.get(self.signal);
        if self.ring.is_in_step(Half::Send, self.position, frames) {
            for channel in 0..self.ring.channels() {
                self.ring
                    .write(channel, self.position, signal.plane(channel));
            }
        }
        self.ring.finish(Half::Send, self.position, frames);
        self.position += frames as u64;
    }
}

impl<F: Float + AtomicSample> Drop for SendProcessor<F> {
    fn drop(&mut self) {
        self.ring.release(Half::Send);
    }
}
