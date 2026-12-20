//! What the tests share: building each node, and measuring a sinusoid.

use std::f64::consts::TAU;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{HysteresisMaterial, Waveshape};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Shape, Source, Step, render, render_honouring_idle};
use tutti_nodes_distortion::{BitCrusher, DiodeClipper, Hysteresis, TubeStage, Waveshaper};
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
        Shape {
            signals: 1,
            controls,
        }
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
    match kind {
        Kind::Shaper(shape) => {
            let (node, controls) = Waveshaper::<F>::new(map, shape, oversampling);
            tweaked(node, moving, move |block| {
                controls
                    .drive
                    .store(tutti_units::Drive::new(0.5 * (1 + block % 5) as f64));
            })
        }
        Kind::Clipper => {
            let (node, controls) = DiodeClipper::<F>::new(map, oversampling);
            tweaked(node, moving, move |block| {
                controls
                    .cutoff
                    .store(Hz::new(1_000.0 * (1 + block % 7) as f64));
                controls
                    .drive
                    .store(Db::new(-12.0 + 6.0 * (block % 5) as f64));
            })
        }
        Kind::Tube => {
            let (node, controls) = TubeStage::<F>::new(map, oversampling);
            tweaked(node, moving, move |block| {
                controls
                    .drive
                    .store(Db::new(-12.0 + 6.0 * (block % 5) as f64));
            })
        }
        Kind::Hysteresis => {
            let (node, controls) =
                Hysteresis::<F>::new(map, HysteresisMaterial::default(), oversampling);
            tweaked(node, moving, move |block| {
                controls
                    .drive
                    .store(Db::new(-12.0 + 6.0 * (block % 5) as f64));
            })
        }
        Kind::Crusher => {
            let (node, controls) = BitCrusher::<F>::new(map);
            tweaked(node, moving, move |block| {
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
    moving: bool,
    tweak: impl FnMut(usize) + 'static,
) -> Instance<F> {
    let instance = Instance::new(node);
    if moving {
        instance.with_tweak(tweak)
    } else {
        instance
    }
}

/// A script of `blocks` blocks of `block` frames of `signal`, with `control` on every control input.
pub(crate) fn script(blocks: usize, block: usize, signal: Source, control: Source) -> Vec<Step> {
    vec![Step::new(block, signal, control); blocks]
}

/// The output of a mono f64 node over `script`, as one sequence of samples.
pub(crate) fn samples(instance: Instance<f64>, kind: Kind, script: &[Step]) -> Vec<f64> {
    render(instance, kind.shape(), RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of a mono f64 node over `script`, called as the renderer calls a node whose control
/// inputs are unwired.
pub(crate) fn samples_unwired(instance: Instance<f64>, kind: Kind, script: &[Step]) -> Vec<f64> {
    render_honouring_idle(instance, kind.shape(), RenderConfig::default(), script)
        .blocks
        .into_iter()
        .flatten()
        .collect()
}

/// The amplitude of the sinusoid of `cycles` per frame in the last `window` samples of `signal`
/// (a sine from frame 0 of the script), by correlation with a sine and a cosine of it. `window`
/// holds a whole number of its cycles, which makes the estimate exact for a sinusoid.
pub(crate) fn amplitude(signal: &[f64], cycles: f64, window: usize) -> f64 {
    let first = signal.len() - window;
    let (mut s, mut c) = (0.0, 0.0);
    for (n, y) in signal[first..].iter().enumerate() {
        let phase = TAU * cycles * (first + n) as f64;
        s += y * phase.sin();
        c += y * phase.cos();
    }
    2.0 * s.hypot(c) / window as f64
}
