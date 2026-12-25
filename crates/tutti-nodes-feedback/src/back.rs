//! The return half of a pair.

use crate::ring::{Half, Ring};
use crate::send::refuse_a_short_delay;
use std::sync::Arc;
use tutti_buffers::{AtomicSample, ChannelMap, Float};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::SharedCounter;
use tutti_units::Losses;

/// The return half of a feedback pair: its output is what the send was given a delay earlier, and
/// it has no input.
///
/// Make the pair with [`feedback`](crate::feedback).
///
/// # Ports
///
/// The declaration is audio output 0, the delayed signal, of the [`ChannelMap`] the pair was made
/// with. There is no input.
///
/// # Latency, tail and idle
///
/// The latency is none: the delay is musical, not processing. The node never reports idle, as a
/// skipped return would let the send write past frames nobody read.
#[derive(Debug)]
pub struct FeedbackReturn<F: Float + AtomicSample> {
    pub(crate) ring: Arc<Ring<F>>,
    pub(crate) map: ChannelMap,
}

impl<F: Float + AtomicSample> FeedbackReturn<F> {
    /// The count of frames of the blocks in which this half found the send out of step with it; the send adds
    /// to the same count.
    #[must_use]
    pub fn losses(&self) -> SharedCounter<Losses> {
        self.ring.losses()
    }
}

impl<F: Float + AtomicSample> Node<F> for FeedbackReturn<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        refuse_a_short_delay(&self.ring, cx.config())?;
        self.ring
            .restart(Half::Return)
            .map_err(PrepareError::failed)?;
        let mut ports = Declaration::new();
        let out = ports.audio_output(self.map);
        let processor = ReturnProcessor {
            ring: Arc::clone(&self.ring),
            out,
            position: 0,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ReturnProcessor<F: Float + AtomicSample> {
    ring: Arc<Ring<F>>,
    out: AudioOutput,
    position: u64,
}

impl<F: Float + AtomicSample> Processor<F> for ReturnProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames().get();
        let (_, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.out);
        if self.ring.is_in_step(Half::Return, self.position, frames) {
            for channel in 0..self.ring.channels() {
                self.ring
                    .read(channel, self.position, out.plane_mut(channel));
            }
        } else {
            out.silence();
        }
        self.ring.finish(Half::Return, self.position, frames);
        self.position += frames as u64;
    }
}

impl<F: Float + AtomicSample> Drop for ReturnProcessor<F> {
    fn drop(&mut self) {
        self.ring.release(Half::Return);
    }
}
