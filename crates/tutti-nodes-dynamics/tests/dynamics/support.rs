//! What the tests of the dynamics nodes share: the checks every node passes, and rendering a node
//! over a script.

use tutti_buffers::Float;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, f32_agrees_with_f64, idle_is_honest, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    render, render_honouring_idle, silent_control_equals_cell, writes_every_output_sample,
};

/// The frames of the blocks of the idle scripts.
pub(crate) const BLOCK: usize = 64;

/// Every check of the contract on the node `make` builds.
pub(crate) fn every_check<F: Float>(mut make: impl FnMut() -> Instance<F>, shape: Shape) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, shape, config);
    non_finite_input_does_not_latch(&mut make, shape, config);
    impulse_arrives_at_latency(&mut make, shape, config);
    silent_control_equals_cell(&mut make, shape, config);
    output_does_not_depend_on_the_cut(&mut make, shape, config);
    process_does_not_allocate(&mut make, shape, config);
}

/// The f32 and the f64 node play the same stream within `bound`.
pub(crate) fn widths_agree(
    make32: impl FnMut() -> Instance<f32>,
    make64: impl FnMut() -> Instance<f64>,
    shape: Shape,
    bound: f64,
) {
    f32_agrees_with_f64(make32, make64, shape, RenderConfig::default(), bound);
}

/// Noise of amplitude `level` on every signal input, `silent` blocks of silence on every input,
/// sound again, a burst on the control inputs over silent signals, silence, sound on both.
pub(crate) fn idle_script(signals: usize, silent: usize, level: f64) -> Vec<Step> {
    let step = |signal, control| {
        let mut step = Step::new(BLOCK, signal, control);
        for index in 0..signals {
            step = step.with_signal(index, signal);
        }
        step
    };
    let mut script = vec![step(Source::Noise(level), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(level), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); silent]);
    script.extend(vec![step(Source::Noise(level), Source::Noise(0.5)); 3]);
    script
}

/// `blocks` blocks of `step`.
pub(crate) fn blocks(blocks: usize, step: Step) -> Vec<Step> {
    vec![step; blocks]
}

/// The output of `node` over `script` as one sequence of samples, every block called.
pub(crate) fn played<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[Step],
) -> Vec<f64> {
    render(Instance::new(node), shape, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is marked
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

/// The skipped and the reporting calls of `node` over `script`, called as the renderer does.
pub(crate) fn idle_of<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[Step],
) -> (usize, usize) {
    let seen = render_honouring_idle(Instance::new(node), shape, RenderConfig::default(), script);
    (seen.skipped, seen.reported)
}

/// The blocks the honest-idle check skipped on `make` over `script`.
pub(crate) fn honest<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    script: &[Step],
) -> usize {
    idle_is_honest(make, shape, RenderConfig::default(), script).skipped
}

/// The bits of `samples`.
pub(crate) fn bits(samples: &[f64]) -> Vec<u64> {
    samples.iter().map(|x| x.to_bits()).collect()
}

/// `got` is within `bound` of `want`.
pub(crate) fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

/// The level of a constant `x`, in dB.
pub(crate) fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// The amplitude of `level` dB.
pub(crate) fn amplitude(level: f64) -> f64 {
    10f64.powf(level / 20.0)
}
