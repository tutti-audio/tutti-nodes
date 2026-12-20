//! What the tests of the compressor share: building the node and rendering it.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Shape, Step, render, render_honouring_idle};
use tutti_nodes_dynamics::{Compressor, CompressorControls, Key};
use tutti_units::{CompressionRatio, Db, Seconds};

/// The signal and the five control inputs.
pub(crate) const OWN: Shape = Shape {
    signals: 1,
    controls: 5,
};

/// The signal, the key and the five control inputs.
pub(crate) const SIDE_CHAIN: Shape = Shape {
    signals: 2,
    controls: 5,
};

/// A mono compressor keyed by `key`, at -18 dB, 4:1, an attack of 1 ms, a release of 100 ms and no
/// makeup, and its cells.
pub(crate) fn compressor<F: Float>(key: Key) -> (Compressor<F>, CompressorControls) {
    let (node, controls) = Compressor::new(ChannelMap::MONO, key);
    controls.threshold.store(Db::new(-18.0));
    controls.ratio.store(CompressionRatio::new(4.0).unwrap());
    controls.attack.store(Seconds::new(0.001));
    controls.release.store(Seconds::new(0.1));
    controls.makeup.store(Db::new(0.0));
    (node, controls)
}

/// The output of `node` over `script` as one sequence of samples, the control inputs read as
/// the samples they hold.
pub(crate) fn samples<F: Float>(node: Compressor<F>, shape: Shape, script: &[Step]) -> Vec<f64> {
    render(Instance::new(node), shape, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of `node` over `script` as the renderer calls a node whose inputs of zeros are
/// marked silent.
pub(crate) fn samples_unwired<F: Float>(
    node: Compressor<F>,
    shape: Shape,
    script: &[Step],
) -> Vec<f64> {
    render_honouring_idle(Instance::new(node), shape, RenderConfig::default(), script)
        .blocks
        .into_iter()
        .flatten()
        .collect()
}

/// `blocks` blocks of `step`.
pub(crate) fn blocks(blocks: usize, step: Step) -> Vec<Step> {
    vec![step; blocks]
}

/// The bits of `samples`.
pub(crate) fn bits(samples: &[f64]) -> Vec<u64> {
    samples.iter().map(|x| x.to_bits()).collect()
}
