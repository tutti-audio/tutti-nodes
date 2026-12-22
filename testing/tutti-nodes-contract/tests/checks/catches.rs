//! Each check fails on the node that breaks the rule it checks.

use crate::probe::{Fault, SHAPE, instance, scaled};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    CellWrite, SkipWrite, Source, Step, every_cell_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, impulse_arrives_at_latency,
    impulse_is_centred_on_latency, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, silent_control_equals_cell, write_while_skipped_gives,
    write_while_skipped_is_heard, writes_every_output_sample,
};

#[test]
#[should_panic(expected = "left unwritten")]
fn an_unwritten_sample_is_caught() {
    writes_every_output_sample(
        || instance::<f32>(Fault::LeavesTheLastFrameUnwritten),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "is still in the output")]
fn a_latched_nan_is_caught() {
    non_finite_input_does_not_latch(
        || instance::<f64>(Fault::LatchesNan),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "the declared latency 0")]
fn a_delay_that_is_not_declared_is_caught() {
    impulse_arrives_at_latency(
        || instance::<f32>(Fault::DelaysWithoutDeclaring),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "the declared latency 5")]
fn a_latency_that_is_not_delivered_is_caught() {
    impulse_arrives_at_latency(
        || instance::<f32>(Fault::DeclaresWithoutDelaying),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "honouring the idle reports")]
fn an_idle_report_over_a_kept_state_is_caught() {
    let step = |signal| Step::new(64, signal, Source::Silence);
    let script = [
        step(Source::Noise(0.5)),
        step(Source::Silence),
        step(Source::Silence),
    ];
    let _ = idle_is_honest(
        || instance::<f64>(Fault::KeepsItsSumWhileIdle),
        SHAPE,
        RenderConfig::default(),
        &script,
    );
}

#[test]
#[should_panic(expected = "a silent control input gives")]
fn a_node_that_reads_the_silence_flag_as_a_value_is_caught() {
    silent_control_equals_cell(
        || instance::<f32>(Fault::ReadsTheSilenceFlag),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "an infinite input")]
fn an_infinity_is_delivered_to_the_node_as_an_infinity_at_f32() {
    non_finite_input_does_not_latch(
        || instance::<f32>(Fault::PanicsOnInfinity),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "an infinite input")]
fn an_infinity_is_delivered_to_the_node_as_an_infinity_at_f64() {
    non_finite_input_does_not_latch(
        || instance::<f64>(Fault::PanicsOnInfinity),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "cut into blocks of 1 frames")]
fn an_output_that_depends_on_where_the_stream_is_cut_is_caught() {
    output_does_not_depend_on_the_cut(
        || instance::<f64>(Fault::DependsOnTheCut),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "f32 gives")]
fn a_node_whose_f32_output_strays_from_its_f64_output_is_caught() {
    f32_agrees_with_f64(
        || instance::<f32>(Fault::CoarseAtF32),
        || instance::<f64>(Fault::CoarseAtF32),
        SHAPE,
        RenderConfig::default(),
        1e-6,
    );
}

#[test]
#[should_panic(expected = "the tail is too short")]
fn a_report_before_the_ring_out_is_caught_though_both_runs_clear_at_the_same_call() {
    let step = |signal| Step::new(64, signal, Source::Silence);
    let script = [
        step(Source::Noise(0.5)),
        step(Source::Silence),
        step(Source::Silence),
    ];
    let _ = idle_is_honest(
        || instance::<f64>(Fault::ReportsBeforeTheRingOut),
        SHAPE,
        RenderConfig::default(),
        &script,
    );
}

#[test]
#[should_panic(expected = "centred on frame")]
fn a_symmetric_response_that_declares_no_latency_is_caught() {
    impulse_is_centred_on_latency(
        || instance::<f64>(Fault::SymmetricUndeclared),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "centred on frame")]
fn a_response_half_a_frame_late_that_declares_two_frames_is_caught() {
    impulse_is_centred_on_latency(
        || instance::<f32>(Fault::MeanOfTwoDeclaredAsTwo),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
#[should_panic(expected = "first called at frame 3")]
fn a_node_that_counts_the_frames_it_was_called_for_is_caught() {
    first_call_equals_silence_before(
        || instance::<f64>(Fault::CountsItsOwnFrames),
        SHAPE,
        RenderConfig::default(),
        3,
    );
}

#[test]
#[should_panic(expected = "skipped through the write the node gives")]
fn a_write_dropped_on_resume_is_caught() {
    write_while_skipped_is_heard(
        || scaled(Fault::DropsAWriteMadeWhileSkipped),
        SHAPE,
        RenderConfig::default(),
        SkipWrite::new(200),
        0.0,
    );
}

#[test]
#[should_panic(expected = "is to land while it is skipped")]
fn a_write_to_a_node_that_is_never_skipped_is_refused() {
    write_while_skipped_is_heard(
        || scaled(Fault::AddsACell),
        SHAPE,
        RenderConfig::default(),
        SkipWrite::new(200),
        0.0,
    );
}

#[test]
#[should_panic(expected = "the check would compare nothing")]
fn a_write_that_is_not_heard_is_refused() {
    write_while_skipped_is_heard(
        || (scaled(Fault::ScalesByACellAndSkips).0, || {}),
        SHAPE,
        RenderConfig::default(),
        SkipWrite::new(200),
        0.0,
    );
}

#[test]
#[should_panic(expected = "the figure is")]
fn a_write_that_does_not_give_the_stated_figure_is_caught() {
    let script = SkipWrite::new(200);
    write_while_skipped_gives(
        || scaled(Fault::ScalesByACellAndSkips),
        SHAPE,
        RenderConfig::default(),
        script,
        |_, _, frame| 0.25 * script.signal.at(0, 0, frame),
        0.0,
    );
}

/// The write of `scaled` as the one cell of its node.
fn one_cell(fault: Fault) -> (tutti_nodes_contract::Instance<f64>, Vec<CellWrite>) {
    let (instance, write) = scaled(fault);
    (instance, vec![CellWrite::new("gain", write)])
}

fn woken(fault: Fault) {
    write_while_skipped_is_heard(
        || scaled(fault),
        SHAPE,
        RenderConfig::default(),
        SkipWrite::new(200).waking(),
        0.0,
    );
}

#[test]
#[should_panic(expected = "the write does not wake the node")]
fn a_node_that_does_not_wake_for_a_write_is_caught() {
    woken(Fault::ScalesByACellAndSkips);
}

#[test]
#[should_panic(expected = "1 blocks before the sound: block 1 from the write")]
fn a_node_that_takes_the_write_it_woke_for_a_call_late_is_caught() {
    // Over a silent signal the late call writes zeros as the called node does, so the signal has
    // to be there in the write's block: the write 1 block before the sound is heard one block late.
    woken(Fault::WakesAndTakesTheWriteLate);
}

#[test]
#[should_panic(expected = "not skipped in the block before the write")]
fn a_write_to_a_node_that_was_not_asleep_is_refused() {
    woken(Fault::AddsACell);
}

#[test]
#[should_panic(expected = "cell `gain` written 1 blocks before the sound: block 1023")]
fn a_cell_that_does_not_wake_is_caught_by_name() {
    every_cell_wakes(
        || one_cell(Fault::ScalesByACellAndSkips),
        SHAPE,
        0,
        RenderConfig::default(),
        SkipWrite::new(1_020).waking(),
        0.0,
    );
}

#[test]
#[should_panic(expected = "not skipped again before the sound")]
fn a_node_that_keeps_waking_for_a_value_it_read_is_caught() {
    every_cell_wakes(
        || one_cell(Fault::KeepsWaking),
        SHAPE,
        0,
        RenderConfig::default(),
        SkipWrite::new(300).waking(),
        0.0,
    );
}

#[test]
#[should_panic(expected = "0 writes for a node of 1 control inputs")]
fn a_cell_with_no_write_is_refused() {
    every_cell_wakes(
        || (scaled(Fault::ScalesByACellAndWakes).0, Vec::new()),
        SHAPE,
        0,
        RenderConfig::default(),
        SkipWrite::new(300).waking(),
        0.0,
    );
}
