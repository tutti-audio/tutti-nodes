//! What the tests of the modulator nodes share: the helpers of the contract crate and the stream
//! of a node as the renderer calls it.

use tutti_buffers::Float;
use tutti_graph_contract::{InputBlock, Instance, Shape};
use tutti_graph_node::Node;
pub(crate) use tutti_nodes_contract::{
    assert_near, assert_same_after, assert_same_bits, channel, played, script, tone,
};

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is flagged
/// silent, as an unwired control input is.
pub(crate) fn played_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[InputBlock],
) -> Vec<f64> {
    tutti_nodes_contract::played_unwired(Instance::new(node), shape, script)
}
