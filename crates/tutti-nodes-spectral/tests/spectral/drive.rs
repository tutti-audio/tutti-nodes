//! A node run over signals a test builds, and the figures read from what it writes.

use tutti_buffers::{Float, MaxBlock};
use tutti_graph_contract::Source;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_contract::assert_same_bits;
use tutti_units::{Frame, SampleRate, Samples};

/// The frames of a call.
const BLOCK: usize = 64;

/// Every channel of every output of `node` over `inputs`, a signal for each channel of each input
/// port in turn, one after the other.
pub(crate) fn drive<F: Float>(
    node: impl Node<F>,
    config: RenderConfig,
    inputs: &[Vec<f64>],
) -> Vec<Vec<f64>> {
    drive_in(node, config, BLOCK, inputs)
}

/// As [`drive`], in calls of `block` frames or less.
pub(crate) fn drive_in<F: Float>(
    node: impl Node<F>,
    config: RenderConfig,
    block: usize,
    inputs: &[Vec<f64>],
) -> Vec<Vec<f64>> {
    run(node, config, block, inputs, |_| {})
}

/// As [`drive`], with `write` called before the call that starts at frame `at`, a multiple of 64.
pub(crate) fn drive_writing<F: Float>(
    node: impl Node<F>,
    config: RenderConfig,
    inputs: &[Vec<f64>],
    at: usize,
    write: impl FnOnce(),
) -> Vec<Vec<f64>> {
    assert!(at.is_multiple_of(BLOCK), "the write is between two calls");
    let mut write = Some(write);
    run(node, config, BLOCK, inputs, |start| {
        if start == at
            && let Some(write) = write.take()
        {
            write();
        }
    })
}

/// Runs `node` in calls of `block` frames or less, `before` each called with its first frame. An
/// input channel with no signal in `inputs`, the control inputs after the signals, reads silence.
fn run<F: Float>(
    mut node: impl Node<F>,
    config: RenderConfig,
    block: usize,
    inputs: &[Vec<f64>],
    mut before: impl FnMut(usize),
) -> Vec<Vec<f64>> {
    let mut rig = NodeRig::<F>::prepare(&mut node, config).expect("the node prepares");
    let ins: Vec<_> = rig
        .declaration()
        .audio_inputs()
        .iter()
        .map(|(port, map)| (port, map.channels().count()))
        .collect();
    let outs: Vec<_> = rig
        .declaration()
        .audio_outputs()
        .iter()
        .map(|(port, map)| (port, map.channels().count()))
        .collect();
    let frames = inputs[0].len();
    let mut got: Vec<Vec<f64>> = outs
        .iter()
        .flat_map(|&(_, channels)| vec![Vec::with_capacity(frames); channels])
        .collect();
    for start in (0..frames).step_by(block) {
        let length = block.min(frames - start);
        before(start);
        let mut signal = inputs.iter();
        for &(port, channels) in &ins {
            let mut planes = rig.audio_input_mut(port);
            for c in 0..channels {
                let Some(from) = signal.next() else {
                    continue;
                };
                for (to, &x) in planes.plane_mut(c).iter_mut().zip(&from[start..][..length]) {
                    *to = F::from_design(x);
                }
            }
        }
        let output = OutputFrame::new(
            Frame::new(start as u64),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(length), output).expect("a block");
        let mut to = got.iter_mut();
        for &(port, channels) in &outs {
            let planes = rig.audio_output(port);
            for c in 0..channels {
                let written = planes.plane(c)[..length].iter();
                to.next()
                    .expect("a plane for each channel")
                    .extend(written.map(|&y| Into::<f64>::into(y)));
            }
        }
    }
    got
}

/// The sum of the squares.
pub(crate) fn energy(signal: &[f64]) -> f64 {
    signal.iter().map(|x| x * x).sum()
}

/// `signal` as late as `latency` frames.
pub(crate) fn late(signal: &[f64], latency: usize) -> Vec<f64> {
    let mut out = vec![0.0; latency];
    out.extend_from_slice(&signal[..signal.len() - latency]);
    out
}

/// Panics unless a node that rested starts again as a new one, whatever its blocks are: noise,
/// a silence longer than the ring-out, and noise from frame 9_101, inside a block, on each of the
/// `channels` channels of the inputs.
pub(crate) fn assert_rests_into_a_new_stream<N: Node<f64>>(
    mut make: impl FnMut() -> N,
    channels: usize,
) {
    let mut play = |first: bool, block: usize| {
        let inputs: Vec<Vec<f64>> = (0..channels)
            .map(|c| {
                (0..12_000)
                    .map(|n| match n {
                        0..901 if first => Source::Noise(0.5).sample_at(c, 0, n),
                        9_101.. => Source::Noise(0.3).sample_at(c, 0, n),
                        _ => 0.0,
                    })
                    .collect()
            })
            .collect();
        let config = RenderConfig::new(
            SampleRate::HZ_48000,
            MaxBlock::new(Samples::new(block)).unwrap(),
            RenderMode::Realtime,
        );
        drive_in(make(), config, block, &inputs)
    };
    let whole = play(true, 64);
    for block in [1, 17, 512] {
        for (cut, out) in play(true, block).iter().zip(&whole) {
            assert_same_bits(out, cut, "the cut");
        }
    }
    for (fresh, out) in play(false, 64).iter().zip(&whole) {
        assert!(fresh[9_101..].iter().any(|&y| y != 0.0), "no sound");
        assert_same_bits(&out[9_101..], &fresh[9_101..], "as a fresh stream");
    }
}
