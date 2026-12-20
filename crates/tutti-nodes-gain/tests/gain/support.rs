//! What the tests of the gain nodes share: the scripts, reading a render, and the checks every node
//! of the crate runs at both widths and every block length.

use tutti_buffers::Float;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Rendered, Shape, Source, Step, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    render, render_honouring_idle, silent_control_equals_cell, writes_every_output_sample,
};

/// `blocks` blocks of `block` frames of `signal` on every signal input, the control inputs reading
/// `control`.
pub(crate) fn script(blocks: usize, block: usize, signal: Source, control: Source) -> Vec<Step> {
    vec![Step::new(block, signal, control); blocks]
}

/// The output of `instance` over `script` with every block called, as one sequence of samples (the
/// planes of the outputs one after the other in each block).
pub(crate) fn samples<F: Float>(instance: Instance<F>, shape: Shape, script: &[Step]) -> Vec<f64> {
    render(instance, shape, RenderConfig::default(), script)
        .into_iter()
        .flatten()
        .collect()
}

/// The output of `instance` over `script` as the renderer calls it: a silent input is marked, an
/// idle node is skipped and an output it marks silent reads as zeros.
pub(crate) fn rendered<F: Float>(instance: Instance<F>, shape: Shape, script: &[Step]) -> Rendered {
    render_honouring_idle(instance, shape, RenderConfig::default(), script)
}

/// Panics unless `got` is within `bound` of `want`.
pub(crate) fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

/// The bits of `samples`, for an exact comparison.
pub(crate) fn bits(samples: &[f64]) -> Vec<u64> {
    samples.iter().map(|x| x.to_bits()).collect()
}

/// Every check of the contract that applies to a node with `shape`, at the default configuration.
pub(crate) fn every_check<F: Float>(mut make: impl FnMut() -> Instance<F>, shape: Shape) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, shape, config);
    non_finite_input_does_not_latch(&mut make, shape, config);
    impulse_arrives_at_latency(&mut make, shape, config);
    silent_control_equals_cell(&mut make, shape, config);
    output_does_not_depend_on_the_cut(&mut make, shape, config);
    process_does_not_allocate(&mut make, shape, config);
}

/// The checks that depend on the block length, at blocks of 1, 16, 17 and 4096 frames at most.
pub(crate) fn checks_at_every_block<F: Float>(mut make: impl FnMut() -> Instance<F>, shape: Shape) {
    use tutti_buffers::MaxBlock;
    use tutti_graph_node::RenderMode;
    use tutti_units::{SampleRate, Samples};
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        writes_every_output_sample(&mut make, shape, config);
        non_finite_input_does_not_latch(&mut make, shape, config);
        silent_control_equals_cell(&mut make, shape, config);
        output_does_not_depend_on_the_cut(&mut make, shape, config);
    }
}

/// Sound, a long silence on every input (the cells move during it), sound again, a burst on the
/// control inputs over silent signals, silence, sound on the signals and on the control inputs.
pub(crate) fn idle_script(block: usize) -> Vec<Step> {
    let step = |signal, control| Step::new(block, signal, control);
    let mut script = vec![step(Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![step(Source::Silence, Source::Silence); 60]);
    script.extend(vec![step(Source::Noise(0.5), Source::Silence); 3]);
    script.extend(vec![step(Source::Silence, Source::Silence); 60]);
    script.extend(vec![step(Source::Silence, Source::Noise(0.5)); 4]);
    script.extend(vec![step(Source::Silence, Source::Silence); 60]);
    script.extend(vec![step(Source::Noise(0.5), Source::Noise(0.5)); 3]);
    script
}
