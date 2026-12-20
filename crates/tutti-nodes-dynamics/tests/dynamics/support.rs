//! What the tests of the dynamics nodes share: the checks every node passes, and rendering a node
//! over a script.

use tutti_buffers::Float;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, f32_agrees_with_f64, idle_is_honest, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    render_honouring_idle, silent_control_equals_cell, writes_every_output_sample,
};
pub(crate) use tutti_nodes_contract::{bits, near};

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

/// Noise of amplitude `level` on every signal input in `loud` blocks of `block` frames, `silent` blocks of silence on
/// every input, and so twice more, with no sound on a control input: a node that is skipped through
/// the silence resumes where a node that runs it is, which a control moving at the resume would
/// not leave (a ramp that a skip jumps over).
pub(crate) fn sound_between_silences(
    block: usize,
    signals: usize,
    loud: usize,
    silent: usize,
    level: f64,
) -> Vec<Step> {
    let step = |signal| {
        let mut step = Step::new(block, signal, Source::Silence);
        for index in 0..signals {
            step = step.with_signal(index, signal);
        }
        step
    };
    let mut script = Vec::new();
    for _ in 0..3 {
        script.extend(vec![step(Source::Noise(level)); loud]);
        script.extend(vec![step(Source::Silence); silent]);
    }
    script.extend(vec![step(Source::Noise(level)); loud]);
    script
}

/// `blocks` blocks of `step`.
pub(crate) fn blocks(blocks: usize, step: Step) -> Vec<Step> {
    vec![step; blocks]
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

/// The level of a constant `x`, in dB.
pub(crate) fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// The amplitude of `level` dB.
pub(crate) fn amplitude(level: f64) -> f64 {
    10f64.powf(level / 20.0)
}

/// The output of `node` over `script` as one sequence of samples, every block called.
pub(crate) fn played<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[Step],
) -> Vec<f64> {
    tutti_nodes_contract::played(Instance::new(node), shape, script)
}

/// The output of `node` over `script` as the renderer calls it: an input of exact zeros is marked
/// silent, as an unwired control input is.
pub(crate) fn played_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    script: &[Step],
) -> Vec<f64> {
    tutti_nodes_contract::played_unwired(Instance::new(node), shape, script)
}

/// The blocks skipped by `make`'s node over `script` as the renderer calls it, and the output of
/// every sample agreeing, bit for bit, with the node called through every block (with no input
/// marked silent, so that it never reports and runs every silence), but for samples that are both
/// under `bound`. The contract's `idle_is_honest` compares a skipped node with one that reports and
/// is called anyway, which clears in each call; this one compares it with a node that never reports,
/// so a clear that is not the rest of the silence is caught.
///
/// A dsp runner that is at rest under a bound (1e-19 in `f32`, 1e-150 in `f64`: its filter states
/// are under it, and keep a limit cycle near the smallest float) skips to the same bits as the run
/// of silence but for output samples under that bound, which the contract's `idle_is_honest`, exact
/// to the bit, does not tolerate.
pub(crate) fn skipping_equals_running<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    script: &[Step],
    bound: f64,
) -> usize {
    let skipped = render_honouring_idle(make(), shape, RenderConfig::default(), script);
    let ran = tutti_nodes_contract::played(make(), shape, script);
    let honoured: Vec<f64> = skipped.blocks.into_iter().flatten().collect();
    assert_eq!(honoured.len(), ran.len());
    for (at, (a, b)) in honoured.iter().zip(&ran).enumerate() {
        assert!(
            a.to_bits() == b.to_bits() || (a.abs() < bound && b.abs() < bound),
            "sample {at}: skipping gives {a:e} where running gives {b:e}",
        );
    }
    skipped.skipped
}
