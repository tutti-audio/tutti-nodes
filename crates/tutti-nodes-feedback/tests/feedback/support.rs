//! What the tests share: the two halves of a pair in rigs, driven in either order.

use tutti_buffers::{AtomicSample, ChannelMap, Float, MaxBlock};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, OutputFrame, RenderConfig, RenderMode,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_feedback::{FeedbackReturn, FeedbackSend, feedback};
use tutti_rt_metrics::SharedCounter;
use tutti_units::{Frame, Samples};

/// The sample rate and mode of every test: the rate is not read.
pub(crate) fn config(max_block: usize) -> RenderConfig {
    RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(max_block)).unwrap(),
        RenderMode::Realtime,
    )
}

/// The frame a block starts at, as the rig is told.
pub(crate) fn output_frame(frame: u64) -> OutputFrame {
    OutputFrame::new(
        Frame::new(frame),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

/// The input of channel `channel` at frame `frame`: distinct for every channel and frame, and
/// never zero.
pub(crate) fn input_sample<F: Float>(channel: usize, frame: u64) -> F {
    F::from_design((channel + 1) as f64 * 0.001 * (frame + 1) as f64)
}

/// Which half of a block runs first.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Order {
    SendFirst,
    ReturnFirst,
}

/// A pair in two rigs.
pub(crate) struct Rigs<F: Wide> {
    pub(crate) send: NodeRig<F>,
    pub(crate) back: NodeRig<F>,
    pub(crate) input: AudioInput,
    pub(crate) output: AudioOutput,
    pub(crate) channels: usize,
    pub(crate) losses: SharedCounter<Samples>,
}

impl<F: Wide> Rigs<F> {
    /// A pair over `map` of `delay` frames, both halves prepared for blocks of `max_block`.
    pub(crate) fn new(map: ChannelMap, delay: usize, max_block: usize) -> Self {
        let (mut send, mut back) = feedback::<F>(map, Samples::new(delay)).expect("a delay");
        Self::from_halves(&mut send, &mut back, max_block)
    }

    pub(crate) fn from_halves(
        send: &mut FeedbackSend<F>,
        back: &mut FeedbackReturn<F>,
        max_block: usize,
    ) -> Self {
        let losses = send.losses();
        let send = NodeRig::prepare(send, config(max_block)).unwrap();
        let back = NodeRig::prepare(back, config(max_block)).unwrap();
        let [input] = send.declaration().audio_inputs().indices().unwrap();
        let [output] = back.declaration().audio_outputs().indices().unwrap();
        let channels = send
            .declaration()
            .audio_inputs()
            .get(input)
            .unwrap()
            .channels()
            .count();
        Self {
            send,
            back,
            input,
            output,
            channels,
            losses,
        }
    }

    /// Runs the send for the block of `frames` frames at `start`, fed `input_sample`, with no allocation.
    pub(crate) fn run_send(&mut self, start: u64, frames: usize) {
        for channel in 0..self.channels {
            let mut planes = self.send.audio_input_mut(self.input);
            for (n, x) in planes.plane_mut(channel)[..frames].iter_mut().enumerate() {
                *x = input_sample(channel, start + n as u64);
            }
        }
        allocates_nothing(|| self.send.run(Samples::new(frames), output_frame(start))).unwrap();
    }

    /// Runs the return for the block of `frames` frames at `start`, with no allocation, and
    /// returns the planes it wrote.
    pub(crate) fn run_back(&mut self, start: u64, frames: usize) -> Vec<Vec<F>> {
        allocates_nothing(|| self.back.run(Samples::new(frames), output_frame(start))).unwrap();
        let planes = self.back.audio_output(self.output);
        (0..self.channels)
            .map(|channel| planes.plane(channel)[..frames].to_vec())
            .collect()
    }

    /// Runs both halves for one block, `order` first, and returns what the return wrote.
    pub(crate) fn block(&mut self, order: Order, start: u64, frames: usize) -> Vec<Vec<F>> {
        match order {
            Order::SendFirst => {
                self.run_send(start, frames);
                self.run_back(start, frames)
            }
            Order::ReturnFirst => {
                let heard = self.run_back(start, frames);
                self.run_send(start, frames);
                heard
            }
        }
    }

    /// The return's output for `total` frames in blocks of `block` frames (the last one may be
    /// shorter), one vector per channel.
    pub(crate) fn play(&mut self, order: Order, block: usize, total: usize) -> Vec<Vec<F>> {
        let mut heard = vec![Vec::new(); self.channels];
        let mut start = 0;
        while start < total {
            let frames = block.min(total - start);
            for (all, part) in heard
                .iter_mut()
                .zip(self.block(order, start as u64, frames))
            {
                all.extend(part);
            }
            start += frames;
        }
        heard
    }
}

/// A float read as an `f64`, exactly.
pub(crate) trait Wide: Float + AtomicSample {
    fn to_exact_f64(self) -> f64;
}

impl Wide for f32 {
    fn to_exact_f64(self) -> f64 {
        f64::from(self)
    }
}

impl Wide for f64 {
    fn to_exact_f64(self) -> f64 {
        self
    }
}

/// The bits of a sample, as an `f64`'s.
pub(crate) fn bits<F: Wide>(x: F) -> u64 {
    x.to_exact_f64().to_bits()
}
