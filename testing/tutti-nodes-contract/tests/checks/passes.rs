//! A node that breaks no rule passes every check, at both widths.

use crate::probe::{Fault, SHAPE, instance};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Source, Step, f32_agrees_with_f64, idle_is_honest, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, render_honouring_idle,
    silent_control_equals_cell, writes_every_output_sample,
};

fn loud_silent_loud(block: usize) -> Vec<Step> {
    let step = |signal| Step::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 4]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    script
}

fn every_check<F: tutti_buffers::Float>() {
    let config = RenderConfig::default();
    writes_every_output_sample(|| instance::<F>(Fault::None), SHAPE, config);
    non_finite_input_does_not_latch(|| instance::<F>(Fault::None), SHAPE, config);
    impulse_arrives_at_latency(|| instance::<F>(Fault::None), SHAPE, config);
    silent_control_equals_cell(|| instance::<F>(Fault::None), SHAPE, config);
    silent_control_equals_cell(|| instance::<F>(Fault::AddsTheControl), SHAPE, config);
    output_does_not_depend_on_the_cut(|| instance::<F>(Fault::None), SHAPE, config);
}

#[test]
fn an_honest_pass_through_differs_across_the_widths_by_the_rounding_of_its_input() {
    f32_agrees_with_f64(
        || instance::<f32>(Fault::None),
        || instance::<f64>(Fault::None),
        SHAPE,
        RenderConfig::default(),
        1e-7,
    );
}

#[test]
fn an_output_marked_silent_and_not_written_reads_as_zeros_and_counts_as_written() {
    let step = |signal| Step::new(64, signal, Source::Silence);
    let script = [
        step(Source::Noise(0.5)),
        step(Source::Silence),
        step(Source::Silence),
    ];
    let rendered = render_honouring_idle(
        instance::<f32>(Fault::MarksSilenceWithoutWriting),
        SHAPE,
        RenderConfig::default(),
        &script,
    );
    assert_eq!(rendered.silenced, 2);
    assert!(
        rendered.blocks[1..]
            .iter()
            .flatten()
            .all(|x| x.to_bits() == 0)
    );
    writes_every_output_sample(
        || instance::<f32>(Fault::MarksSilenceWithoutWriting),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
fn an_honest_pass_through_passes_every_check_at_f32() {
    every_check::<f32>();
}

#[test]
fn an_honest_pass_through_passes_every_check_at_f64() {
    every_check::<f64>();
}

#[test]
fn a_node_that_reports_idle_on_silence_and_keeps_no_state_is_honest_and_is_skipped() {
    let summary = idle_is_honest(
        || instance::<f32>(Fault::ReportsIdle),
        SHAPE,
        RenderConfig::default(),
        &loud_silent_loud(64),
    );
    assert_eq!(summary.blocks, 10);
    assert_eq!(
        summary.skipped, 3,
        "the first silent block reports; the next three are skipped"
    );
}

#[test]
fn a_node_that_never_reports_idle_is_never_skipped() {
    let summary = idle_is_honest(
        || instance::<f64>(Fault::None),
        SHAPE,
        RenderConfig::default(),
        &loud_silent_loud(64),
    );
    assert_eq!(summary.skipped, 0);
}
