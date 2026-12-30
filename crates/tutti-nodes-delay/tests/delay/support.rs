//! What the tests of the delay nodes share: the helpers of the contract crate and the figures of the
//! delay tests.

use tutti_buffers::Float;
use tutti_graph_contract::{InputBlock, Instance, Shape};
use tutti_graph_node::Node;
pub(crate) use tutti_nodes_contract::{
    amplitude, assert_near, assert_same_after, assert_same_bits, channel, played,
    played_with_config, script,
};

/// The sample rate of `RenderConfig::default()`.
pub(crate) const RATE: f64 = 48_000.0;

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is flagged
/// silent, as an unwired control input is.
pub(crate) fn played_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[InputBlock],
) -> Vec<f64> {
    tutti_nodes_contract::played_unwired(Instance::new(node), shape, script)
}

/// `frames` frames of delay as seconds at the rate of the tests.
pub(crate) fn seconds(frames: f64) -> tutti_units::Seconds {
    tutti_units::Seconds::new(frames / RATE)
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
