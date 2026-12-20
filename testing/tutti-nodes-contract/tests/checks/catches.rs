//! Each check fails on the node that breaks the rule it checks.

use crate::probe::{Fault, SHAPE, instance};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Source, Step, idle_is_honest, impulse_arrives_at_latency, non_finite_input_does_not_latch,
    silent_control_equals_cell, writes_every_output_sample,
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
