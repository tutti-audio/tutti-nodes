//! The send half of a pair.

use crate::ring::{DelayShorterThanBlock, Half, Ring};
use std::sync::Arc;
use tutti_buffers::{AtomicSample, ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_rt_metrics::SharedCounter;
use tutti_units::Losses;

/// The send half of a feedback pair: it writes its input into the ring and has no output.
///
/// Make the pair with [`feedback`](crate::feedback).
///
/// # Ports
///
/// The declaration is audio input 0, the signal, of the [`ChannelMap`] the pair was made with.
/// There is no output.
///
/// # Latency, tail and idle
///
/// The latency is none: the delay is musical, not processing. The node never reports idle, as
/// a skipped send leaves the return reading frames nothing wrote.
#[derive(Debug)]
pub struct FeedbackSend<F: Float + AtomicSample> {
    pub(crate) ring: Arc<Ring<F>>,
    pub(crate) map: ChannelMap,
}

impl<F: Float + AtomicSample> FeedbackSend<F> {
    /// The count of frames of the blocks in which this half found the return out of step with it; the return
    /// adds to the same count.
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
