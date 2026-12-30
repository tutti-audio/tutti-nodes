//! What the tests share: building each node, and measuring a sinusoid.

use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{HysteresisMaterial, Waveshape};
use tutti_graph_contract::{InputBlock, Instance, Shape};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::played;
use tutti_nodes_contract::render_honouring_idle;
pub(crate) use tutti_nodes_contract::{amplitude, script};
use tutti_nodes_distortion::{
    BitCrusher, ClipperDrive, DiodeClipper, Hysteresis, HysteresisDrive, TubeDrive, TubeStage,
    Waveshaper,
};
use tutti_units::{BitDepth, Db, HoldFactor, Hz};

/// What a test builds: the node and the shape of its audio inputs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    Shaper(Waveshape),
    Clipper,
    Tube,
    Hysteresis,
    Crusher,
}

impl Kind {
    /// One signal input, and the control inputs of the node.
    pub(crate) fn shape(self) -> Shape {
        let controls = match self {
            Self::Shaper(_) | Self::Tube | Self::Hysteresis => 1,
            Self::Clipper | Self::Crusher => 2,
        };
        Shape::new(1, controls)
    }
}

/// A node of `kind` over `map` at `oversampling`. With `moving` a hook moves its cells before every
/// block, so a check also covers a cell that changes.
pub(crate) fn node<F: Float>(
    kind: Kind,
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    moving: bool,
) -> Instance<F> {
    node_moved_every(kind, map, oversampling, moving.then_some(1))
}

/// [`node`] with its cells moved once every `every` blocks, or not at all.
pub(crate) fn node_moved_every<F: Float>(
    kind: Kind,
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    every: Option<usize>,
) -> Instance<F> {
    match kind {
        Kind::Shaper(shape) => {
            let (node, controls) = Waveshaper::<F>::new(map, shape, oversampling);
            tweaked(node, every, move |block| {
                controls
                    .drive
                    .store(tutti_units::Drive::new(0.5 * (1 + block % 5) as f64));
            })
        }
        Kind::Clipper => {
            let (node, controls) = DiodeClipper::<F>::new(map, oversampling);
            tweaked(node, every, move |block| {
                controls
                    .cutoff
                    .store(Hz::new(1_000.0 * (1 + block % 7) as f64));
                controls
                    .drive
                    .store(ClipperDrive::new(Db::new(-12.0 + 6.0 * (block % 5) as f64)).unwrap());
            })
        }
        Kind::Tube => {
            let (node, controls) = TubeStage::<F>::new(map, oversampling);
            tweaked(node, every, move |block| {
                controls
                    .drive
                    .store(TubeDrive::new(Db::new(-12.0 + 6.0 * (block % 5) as f64)).unwrap());
            })
        }
        Kind::Hysteresis => {
            let (node, controls) =
                Hysteresis::<F>::new(map, HysteresisMaterial::default(), oversampling);
            tweaked(node, every, move |block| {
                controls.drive.store(
                    HysteresisDrive::new(Db::new(-12.0 + 6.0 * (block % 5) as f64)).unwrap(),
                );
            })
        }
        Kind::Crusher => {
            let (node, controls) = BitCrusher::<F>::new(map);
            tweaked(node, every, move |block| {
                controls
                    .bits
                    .store(BitDepth::new(2.0 + (block % 6) as f64).unwrap());
                controls
                    .hold
                    .store(HoldFactor::new(1.0 + (block % 4) as f64).unwrap());
            })
        }
    }
}

fn tweaked<F: Float>(
    node: impl tutti_graph_node::Node<F> + 'static,
    every: Option<usize>,
    mut tweak: impl FnMut(usize) + 'static,
) -> Instance<F> {
    let instance = Instance::new(node);
    match every {
        Some(every) => instance.with_tweak(move |block| tweak(block / every)),
        None => instance,
    }
}

/// The output of a mono f64 node over `script`, as one sequence of samples.
pub(crate) fn samples(instance: Instance<f64>, kind: Kind, script: &[InputBlock]) -> Vec<f64> {
    played(instance, kind.shape(), script)
}

/// The output of a mono f64 node over `script`, called as the renderer calls a node whose control
/// inputs are unwired.
pub(crate) fn samples_unwired(
    instance: Instance<f64>,
    kind: Kind,
    script: &[InputBlock],
) -> Vec<f64> {
    render_honouring_idle(instance, kind.shape(), RenderConfig::default(), script)
        .blocks
        .into_iter()
        .flatten()
        .collect()
}
