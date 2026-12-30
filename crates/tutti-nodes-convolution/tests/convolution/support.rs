//! What the tests of the convolution nodes share: responses, the direct convolution they are read
//! against and a rig that is driven one block at a time, so a response can be published between
//! two.

use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes};
use tutti_dsp_fir::FftFloat;
use tutti_graph_contract::Source;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig};
use tutti_nodes_convolution::{
    Convolver, Head, ImpulseResponse, MatrixImpulseResponse, Partitioning, ResponseHandle,
    SwapSettings,
};
use tutti_units::{Frame, SampleRate, Samples, Seconds};

/// The sample rate of `RenderConfig::default()`.
pub(crate) const RATE: SampleRate = SampleRate::HZ_48000;

/// Partitions of `partition` frames with the head `head`.
pub(crate) fn cut(partition: usize, head: Head) -> Partitioning {
    Partitioning {
        partition: Samples::new(partition),
        head,
    }
}

/// The response of one plane of taps for each of `taps`, all of one length.
pub(crate) fn response<F: Float + FftFloat>(
    taps: &[&[f64]],
    cut: Partitioning,
) -> ImpulseResponse<F> {
    let flat: Vec<f64> = taps.concat();
    let planes = Planes::new(&flat, ChannelCount::clamped(taps.len())).unwrap();
    ImpulseResponse::new(&planes, RATE, cut).unwrap()
}

/// The matrix from `inputs` to `outputs` channels of one plane of taps for each path, all of one
/// length, input-major.
pub(crate) fn matrix(
    inputs: usize,
    outputs: usize,
    taps: &[&[f64]],
    cut: Partitioning,
) -> MatrixImpulseResponse<f64> {
    let flat: Vec<f64> = taps.concat();
    let planes = Planes::new(&flat, ChannelCount::clamped(taps.len())).unwrap();
    MatrixImpulseResponse::new(
        ChannelCount::clamped(inputs),
        ChannelCount::clamped(outputs),
        &planes,
        RATE,
        cut,
    )
    .unwrap()
}

/// A mono convolver on `taps` that takes responses up to `longest` frames and fades over `fade`
/// frames.
pub(crate) fn mono(
    taps: &[f64],
    cut: Partitioning,
    longest: usize,
    fade: usize,
) -> (Convolver<f64>, ResponseHandle<ImpulseResponse<f64>>) {
    let (node, controls) = Convolver::new(
        ChannelMap::MONO,
        response(&[taps], cut),
        swap(longest, fade),
    )
    .unwrap();
    (node, controls.response)
}

/// A swap that takes `longest` frames and fades over `fade`.
pub(crate) fn swap(longest: usize, fade: usize) -> SwapSettings {
    SwapSettings {
        longest: Samples::new(longest),
        fade: Seconds::new(fade as f64 / RATE.get()),
    }
}

/// `len` taps of zeros but for `taps`, each a frame and a value.
pub(crate) fn taps(len: usize, taps: &[(usize, f64)]) -> Vec<f64> {
    let mut out = vec![0.0; len];
    for &(at, value) in taps {
        out[at] = value;
    }
    out
}

/// The noise at graph frame `frame` of the signal's channel `channel`.
pub(crate) fn noise(channel: usize, frame: usize) -> f64 {
    Source::Noise(0.5).sample_at(0, channel, frame as u64)
}

/// Frame `n` of the convolution of `signal` with `taps` delayed by `delay`, summed directly.
pub(crate) fn direct(signal: impl Fn(usize) -> f64, taps: &[f64], delay: usize, n: usize) -> f64 {
    taps.iter()
        .enumerate()
        .filter(|&(k, _)| k + delay <= n)
        .map(|(k, h)| h * signal(n - delay - k))
        .sum()
}

/// A node with one signal input and one output, driven one block at a time from graph frame 0 as
/// the renderer drives it: it is skipped while idle, an input of zeros marked silent.
pub(crate) struct Rig {
    rig: NodeRig<f64>,
    pub(crate) frame: usize,
}

impl Rig {
    pub(crate) fn new(node: &mut impl Node<f64>) -> Self {
        let mut rig = NodeRig::prepare(node, RenderConfig::default()).unwrap();
        rig.honour_idle(true);
        Self { rig, frame: 0 }
    }

    /// Whether the block just run was skipped.
    pub(crate) fn is_skipped(&self) -> bool {
        self.rig.is_skipped()
    }

    /// Runs `frames` frames of `signal`, a function of the channel and the graph frame, and returns
    /// the output's planes.
    pub(crate) fn run(
        &mut self,
        frames: usize,
        signal: impl Fn(usize, usize) -> f64,
    ) -> Vec<Vec<f64>> {
        let port = self
            .rig
            .declaration()
            .audio_inputs()
            .iter()
            .next()
            .unwrap()
            .0;
        let mut zeros = true;
        let mut planes = self.rig.audio_input_mut(port);
        for c in 0..planes.channels().count() {
            for (n, x) in planes.plane_mut(c)[..frames].iter_mut().enumerate() {
                *x = signal(c, self.frame + n);
                zeros &= *x == 0.0;
            }
        }
        if zeros {
            self.rig.silence_audio_input(port);
        }
        let output = OutputFrame::new(
            Frame::new(self.frame as u64),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        self.rig.run(Samples::new(frames), output).unwrap();
        self.frame += frames;
        let port = self
            .rig
            .declaration()
            .audio_outputs()
            .iter()
            .next()
            .unwrap()
            .0;
        self.rig
            .audio_output(port)
            .iter()
            .map(|plane| plane[..frames].to_vec())
            .collect()
    }

    /// The first channel of `blocks` blocks of `frames` frames of `signal`, end to end.
    pub(crate) fn stream(
        &mut self,
        blocks: usize,
        frames: usize,
        signal: impl Fn(usize, usize) -> f64,
    ) -> Vec<f64> {
        (0..blocks)
            .flat_map(|_| self.run(frames, &signal).swap_remove(0))
            .collect()
    }
}
