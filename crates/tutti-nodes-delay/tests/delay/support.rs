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
