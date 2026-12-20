//! What the tests of the modulator nodes share: rendering a node over a script and reading the
//! output.

use tutti_buffers::Float;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, Step, render, render_honouring_idle};

/// A script of `blocks` blocks of `block` frames of `signal`, with `control` on every control input.
pub(crate) fn script(blocks: usize, block: usize, signal: Source, control: Source) -> Vec<Step> {
    vec![Step::new(block, signal, control); blocks]
}

/// The output of `instance` over `script`, as one sequence of samples, every block called.
pub(crate) fn played<F: Float>(instance: Instance<F>, shape: Shape, script: &[Step]) -> Vec<f64> {
    render(instance, shape, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is flagged
/// silent, as an unwired control input is.
pub(crate) fn played_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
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

/// Whether the two streams are within `bound` of each other from frame `from` on.
pub(crate) fn same_after(a: &[f64], b: &[f64], from: usize, bound: f64, what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: the lengths differ");
    for (n, (x, y)) in a.iter().zip(b).enumerate().skip(from) {
        assert!((x - y).abs() <= bound, "{what}: frame {n}: {x} against {y}");
    }
}

/// Whether the two streams hold the same bits.
pub(crate) fn same_bits(a: &[f64], b: &[f64], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: the lengths differ");
    let at = a
        .iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits());
    assert_eq!(at, None, "{what}: the streams differ");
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

/// The sinusoid of `cycles` per frame in `window` samples of `signal` from frame `from`, by
/// correlation with a sine and a cosine of it: its amplitude and its phase in radians (the phase of
/// `a sin(2 pi cycles n + phase)` at frame `n` of the script).
///
/// With `window` a whole number of cycles of `cycles`, and of every other sinusoid in the signal,
/// the others correlate to zero.
pub(crate) fn tone(signal: &[f64], cycles: f64, from: usize, window: usize) -> (f64, f64) {
    let (mut s, mut c) = (0.0, 0.0);
    for (n, y) in signal[from..from + window].iter().enumerate() {
        let phase = std::f64::consts::TAU * cycles * (from + n) as f64;
        s += y * phase.sin();
        c += y * phase.cos();
    }
    (2.0 * s.hypot(c) / window as f64, c.atan2(s))
}
