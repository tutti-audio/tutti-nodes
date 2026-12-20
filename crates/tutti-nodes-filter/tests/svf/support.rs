//! What the tests of the filter share: building the node, and measuring a gain.

use std::f64::consts::TAU;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Lerp;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Shape, Source, Step, render, render_honouring_idle};
use tutti_nodes_filter::{Response, Svf, SvfControls};
use tutti_units::{Hz, Q};

/// One signal input and the two control inputs.
pub(crate) const SHAPE: Shape = Shape {
    signals: 1,
    controls: 2,
};

pub(crate) const RATE: f64 = 48_000.0;

/// The responses the node offers.
pub(crate) const RESPONSES: [Response; 6] = [
    Response::LowPass,
    Response::HighPass,
    Response::BandPass,
    Response::ConstantSkirtBandPass,
    Response::Notch,
    Response::AllPass,
];

/// A mono filter and its cells.
pub(crate) fn filter<F: Float + Lerp>(
    response: Response,
    cutoff: f64,
    resonance: f64,
) -> (Svf<F>, SvfControls) {
    Svf::new(
        ChannelMap::MONO,
        response,
        Hz::new(cutoff),
        Q::new(resonance).unwrap(),
    )
}

/// A script of `blocks` blocks of `block` frames of `signal`, with `control` on both control inputs.
pub(crate) fn script(blocks: usize, block: usize, signal: Source, control: Source) -> Vec<Step> {
    vec![Step::new(block, signal, control); blocks]
}

/// The output of a mono filter over `script`, as one sequence of samples.
pub(crate) fn samples<F: Float + Lerp>(node: Svf<F>, script: &[Step]) -> Vec<f64> {
    render(Instance::new(node), SHAPE, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of a mono filter over `script`, called as the renderer calls a node whose control
/// inputs are unwired: they are flagged silent, so the filter retargets once per block.
pub(crate) fn samples_unwired<F: Float + Lerp>(node: Svf<F>, script: &[Step]) -> Vec<f64> {
    render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), script)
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

/// The gain of a mono `response` filter of cutoff `cutoff` and resonance `resonance` (f64) at
/// `hz`, from a sine of amplitude 1 through 48 blocks of 480 frames. `hz` is a multiple of 10 Hz.
pub(crate) fn gain_at(response: Response, cutoff: f64, resonance: f64, hz: f64) -> f64 {
    let (node, _) = filter::<f64>(response, cutoff, resonance);
    let cycles = hz / RATE;
    let out = samples_unwired(
        node,
        &script(48, 480, Source::Sine(cycles), Source::Silence),
    );
    amplitude(&out, cycles, 4_800)
}

/// The output of a mono `response` filter of f64 over 48 blocks of 480 frames of a constant 1.0.
pub(crate) fn step_response(response: Response, cutoff: f64, resonance: f64) -> Vec<f64> {
    let (node, _) = filter::<f64>(response, cutoff, resonance);
    samples_unwired(
        node,
        &script(48, 480, Source::Constant(1.0), Source::Silence),
    )
}
