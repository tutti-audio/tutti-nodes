//! What the tests of the delay nodes share: rendering a node over a script and reading the output.

use tutti_buffers::Float;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Source, Step, render, render_honouring_idle};

/// The sample rate of `RenderConfig::default()`.
pub(crate) const RATE: f64 = 48_000.0;

/// A script of `blocks` blocks of `block` frames of `signal`, with `control` on every control input.
pub(crate) fn script(blocks: usize, block: usize, signal: Source, control: Source) -> Vec<Step> {
    vec![Step::new(block, signal, control); blocks]
}

/// The output of `instance` over `script`, as one sequence of samples, every block called.
pub(crate) fn played<F: Float>(
    instance: Instance<F>,
    shape: tutti_nodes_contract::Shape,
    script: &[Step],
) -> Vec<f64> {
    render(instance, shape, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is flagged
/// silent, as an unwired control input is.
pub(crate) fn played_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: tutti_nodes_contract::Shape,
    script: &[Step],
) -> Vec<f64> {
    render_honouring_idle(Instance::new(node), shape, RenderConfig::default(), script)
        .blocks
        .into_iter()
        .flatten()
        .collect()
}

/// Whether `got` is within `bound` of `want`, with `what` naming the pair in the failure.
pub(crate) fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

/// `frames` frames of delay as seconds at the rate of the tests.
pub(crate) fn seconds(frames: f64) -> tutti_units::Seconds {
    tutti_units::Seconds::new(frames / RATE)
}

/// Whether the two streams hold the same bits from frame `from` on.
pub(crate) fn same_after(a: &[f64], b: &[f64], from: usize, bound: f64, what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: the lengths differ");
    for (n, (x, y)) in a.iter().zip(b).enumerate().skip(from) {
        assert!((x - y).abs() <= bound, "{what}: frame {n}: {x} against {y}");
    }
}

/// The frame of the loudest sample of `signal`.
pub(crate) fn loudest(signal: &[f64]) -> usize {
    signal
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map(|(n, _)| n)
        .unwrap()
}

/// Channel `channel` of an output of `channels` planes per block of `block` frames, as one stream:
/// the renderer's output lists the planes of each block one after the other.
pub(crate) fn channel(out: &[f64], block: usize, channels: usize, channel: usize) -> Vec<f64> {
    out.chunks(block * channels)
        .flat_map(|chunk| {
            chunk[channel * block..(channel + 1) * block]
                .iter()
                .copied()
        })
        .collect()
}

/// The output of `instance` over `script` at `config`, as one sequence of samples.
pub(crate) fn played_at<F: Float>(
    instance: Instance<F>,
    shape: tutti_nodes_contract::Shape,
    config: RenderConfig,
    script: &[Step],
) -> Vec<f64> {
    render(instance, shape, config, script)
        .into_iter()
        .flatten()
        .collect()
}

/// The amplitude of the sinusoid of `cycles` per frame in the last `window` samples of `signal` (a
/// sine from frame 0 of the script), by correlation with a sine and a cosine of it.
pub(crate) fn amplitude(signal: &[f64], cycles: f64, window: usize) -> f64 {
    let first = signal.len() - window;
    let (mut s, mut c) = (0.0, 0.0);
    for (n, y) in signal[first..].iter().enumerate() {
        let phase = std::f64::consts::TAU * cycles * (first + n) as f64;
        s += y * phase.sin();
        c += y * phase.cos();
    }
    2.0 * s.hypot(c) / window as f64
}
