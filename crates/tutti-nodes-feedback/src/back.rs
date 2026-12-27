//! The return half of a pair.

use crate::ring::{Half, Ring};
use crate::send::refuse_a_short_delay;
use std::sync::Arc;
use tutti_buffers::{AtomicSample, ChannelMap, Float};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::SharedCounter;
use tutti_units::Samples;

/// The way out of a feedback loop: plays what the [`FeedbackSend`](crate::FeedbackSend) got a fixed
/// time earlier.
///
/// Make both with [`feedback`](crate::feedback), and add both to the graph in one commit.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio output 0 | the delayed signal, with the channels given to [`feedback`](crate::feedback) |
///
/// It has no input.
///
/// # Latency, tail and idle
///
/// It has no latency: its delay is meant to be heard. It never reports idle: the send would then
/// write over frames nothing read.
///
/// # Examples
///
/// Until the send has put something in, the return is silent:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_feedback::feedback;
/// use tutti_units::{Frame, Samples};
///
/// let (_send, mut back) = feedback::<f32>(ChannelMap::MONO, Samples::new(512))?;
/// let mut rig = NodeRig::prepare(&mut back, RenderConfig::default())?;
/// let [output] = rig.declaration().audio_outputs().indices()?;
/// let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
/// assert_eq!(rig.audio_output(output).plane(0), [0.0; 64]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [`feedback`](crate::feedback) example runs both ends.
#[derive(Debug)]
pub struct FeedbackReturn<F: Float + AtomicSample> {
    pub(crate) ring: Arc<Ring<F>>,
    pub(crate) map: ChannelMap,
}

impl<F: Float + AtomicSample> FeedbackReturn<F> {
    /// Returns the count of frames lost because the two ends were out of step.
    ///
    /// It is the same count as [`FeedbackSend::losses`](crate::FeedbackSend::losses), which has an
    /// example.
    #[must_use]
    pub fn losses(&self) -> SharedCounter<Samples> {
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
