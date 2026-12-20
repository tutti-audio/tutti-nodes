//! What the test binaries of the filters share: measuring a gain through a node.

use std::f64::consts::TAU;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, f32_agrees_with_f64, idle_is_honest, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    render, silent_control_equals_cell, writes_every_output_sample,
};

pub(crate) const RATE: f64 = 48_000.0;

/// Panics unless `got` is within `bound` of `want`.
pub(crate) fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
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

/// The output of `node` over `script`, the planes of its outputs one after the other in each block,
/// the blocks end to end.
pub(crate) fn samples<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[Step],
) -> Vec<f64> {
    render(Instance::new(node), shape, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The gain of the mono `node` at `hz` (a multiple of 10 Hz), from a sine of amplitude 1 through 200
/// blocks of 480 frames, with each control input of `wires` (its index and what it reads) wired.
pub(crate) fn gain_at(
    node: impl Node<f64> + 'static,
    shape: Shape,
    hz: f64,
    wires: &[(usize, Source)],
) -> f64 {
    let cycles = hz / RATE;
    let step = wires.iter().fold(
        Step::new(480, Source::Sine(cycles), Source::Silence),
        |step, &(index, source)| step.with_control(index, source),
    );
    amplitude(&samples(node, shape, &vec![step; 200]), cycles, 4_800)
}

/// The last sample of the mono `node` after 200 blocks of 480 frames of a constant 1.0, the gain at
/// DC of a filter that has come to rest.
pub(crate) fn at_rest(node: impl Node<f64> + 'static, shape: Shape) -> f64 {
    let script = vec![Step::new(480, Source::Constant(1.0), Source::Silence); 200];
    *samples(node, shape, &script).last().unwrap()
}

/// What a check is asked of a node that cannot take every one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Checks {
    /// Whether the first response to an impulse is at the declared latency: false for a node
    /// whose own effect is a delay.
    pub(crate) impulse: bool,
}

impl Checks {
    pub(crate) const ALL: Self = Self { impulse: true };
}

/// Every check of the contract on the node `make` builds, with the control inputs of `shape`.
pub(crate) fn every_check<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    checks: Checks,
) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, shape, config);
    non_finite_input_does_not_latch(&mut make, shape, config);
    if checks.impulse {
        impulse_arrives_at_latency(&mut make, shape, config);
    }
    silent_control_equals_cell(&mut make, shape, config);
    output_does_not_depend_on_the_cut(&mut make, shape, config);
    process_does_not_allocate(&mut make, shape, config);
}

/// Every check at f32 and f64, mono and stereo, of the node `make` builds over a map and a width.
pub(crate) fn every_check_at_both_widths(
    shape: Shape,
    checks: Checks,
    make32: impl Fn(ChannelMap) -> Instance<f32>,
    make64: impl Fn(ChannelMap) -> Instance<f64>,
) {
    for map in [ChannelMap::MONO, ChannelMap::STEREO] {
        every_check(|| make32(map), shape, checks);
        every_check(|| make64(map), shape, checks);
    }
}

/// A script of sound, `silent` blocks of silence on every input (the cells move during it), sound
/// again, a burst on the control inputs over a silent signal, silence, then sound on both.
pub(crate) fn idle_script(block: usize, silent: usize) -> Vec<Step> {
    let step = |signal, control| Step::new(block, signal, control);
    let mut script = vec![step(Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(0.5), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(0.5), Source::Noise(0.5)); 3]);
    script
}

/// The idle reports of the node `make` builds are honest, and it is skipped in more than 100
/// blocks of `idle_script` of blocks of `block` frames and 60 silent blocks.
pub(crate) fn idle_reports_are_honest<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    block: usize,
) {
    idle_reports_are_honest_after(make, shape, block, 60);
}

/// The idle reports of the node `make` builds are honest, and it is skipped in more than 100
/// blocks of `idle_script` of blocks of `block` frames and `silent` silent blocks.
pub(crate) fn idle_reports_are_honest_after<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    block: usize,
    silent: usize,
) {
    let summary = idle_is_honest(
        &mut make,
        shape,
        RenderConfig::default(),
        &idle_script(block, silent),
    );
    assert!(
        summary.skipped > 100,
        "skipped in {} blocks",
        summary.skipped
    );
}

/// The f32 and the f64 node play the same stream to within `bound`.
pub(crate) fn widths_agree(
    make32: impl FnMut() -> Instance<f32>,
    make64: impl FnMut() -> Instance<f64>,
    shape: Shape,
    bound: f64,
) {
    f32_agrees_with_f64(make32, make64, shape, RenderConfig::default(), bound);
}
