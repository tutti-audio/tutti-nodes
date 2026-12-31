//! The checks of `tutti-nodes-contract`, with events.

use tutti_buffers::Float;
use tutti_dsp_sample::SamplePoint;
use tutti_events::Timed;
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Shape, Source, event_while_skipped_is_heard, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_sfz::{Outputs, SfzConfig, SfzNode};
use tutti_ump::Ump;

use crate::support::*;

/// No signal input, and the level control input.
const SHAPE: Shape = Shape::new(0, 1);

/// Notes, pedals and cuts every 700 frames, past the frames any check reads.
fn phrase() -> Vec<Timed<Ump>> {
    (0..30)
        .flat_map(|k| {
            let at = k * 700;
            [
                on(at + 5, 60),
                control(at + 101, 64, 127),
                on(at + 103, 67),
                off(at + 333, 67),
                control(at + 400, 64, 0),
                off(at + 455, 60),
                control(at + 600, 120, 0),
            ]
        })
        .collect()
}

/// Two voices, so that a phrase fills them.
fn played<F: Float + SamplePoint<F>>() -> Instance<F> {
    let text = "<region> sample=ramp.wav lokey=0 hikey=127 pitch_keycenter=60 effect1=50\n\
                <region> sample=c5.wav key=67 output=1 effect2=25 effect3=25 effect4=25";
    let config = SfzConfig {
        outputs: Outputs::new(2).expect("two outputs"),
        ..config(2)
    };
    let (node, _) = SfzNode::new(loaded(text), config);
    Instance::new(node).with_events(0, phrase())
}

fn checks<F: Float + SamplePoint<F>>() {
    let config = RenderConfig::default();
    writes_every_output_sample(played::<F>, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(played::<F>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(played::<F>, SHAPE, config).unwrap();
    first_call_equals_silence_before(played::<F>, SHAPE, config, tutti_units::Frame::new(1_003))
        .unwrap();
    process_does_not_allocate(played::<F>, SHAPE, config).unwrap();
}

#[test]
fn the_node_keeps_the_contract_at_f32() {
    checks::<f32>();
}

#[test]
fn the_node_keeps_the_contract_at_f64() {
    checks::<f64>();
}

#[test]
fn the_widths_of_the_node_agree() {
    f32_agrees_with_f64(
        played::<f32>,
        played::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-5,
    )
    .unwrap();
}

/// One note of the constant sample, with the default release of 48 frames.
fn one_voice() -> Instance<f64> {
    let (node, _) = SfzNode::new(loaded::<f64>("<region> sample=c5.wav key=60"), config(2));
    Instance::new(node)
}

#[test]
fn the_node_sleeps_exactly_while_no_voice_sounds() {
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 30];
    let make = || {
        one_voice().with_events(
            0,
            [
                control(3, 7, 90),
                on(700, 60),
                off(750, 60),
                on(1_300, 60),
                off(1_400, 60),
            ],
        )
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &script).unwrap();
    // Blocks 1 to 9 are skipped (the control change is in block 0). The first note starts in
    // block 10 and its release ends in block 12, which reports: blocks 13 to 19. The second
    // ends in block 22: blocks 23 to 29.
    assert_eq!(summary.skipped, 9 + 7 + 7, "{summary:?}");
}

#[test]
fn an_event_wakes_a_sleeping_node() {
    event_while_skipped_is_heard(
        one_voice,
        0,
        on(0, 60).value,
        SHAPE,
        RenderConfig::default(),
        Gap::new(110),
        0.0,
    )
    .unwrap();
}
