//! Silence: an amplitude of zero writes `+0.0`, marks the output and never reports idle.

use crate::support::{SHAPE, oscillator};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_contract::{Instance, Source, Step, render_honouring_idle};
use tutti_nodes_oscillator::OscillatorWave;
use tutti_units::{Amplitude, Frame, Samples};

fn at(frame: u64) -> OutputFrame {
    OutputFrame::new(
        Frame::new(frame),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

#[test]
fn an_amplitude_of_zero_writes_positive_zero_and_marks_the_output_silent() {
    let (node, _) = oscillator::<f32>(OscillatorWave::Saw, 1_000.0, 0.0);
    let script = vec![Step::new(100, Source::Silence, Source::Silence); 3];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    assert_eq!(
        rendered.silenced, 3,
        "one output in each of the three calls"
    );
    assert!(rendered.blocks.iter().flatten().all(|x| x.to_bits() == 0));
}

#[test]
fn an_amplitude_of_zero_with_sound_on_the_amplitude_input_is_not_marked_silent() {
    let (node, _) = oscillator::<f32>(OscillatorWave::Saw, 1_000.0, 0.0);
    let script = vec![
        Step::new(100, Source::Silence, Source::Silence)
            .with_control(1, Source::Noise(1.0));
        3
    ];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    assert_eq!(rendered.silenced, 0);
    assert!(rendered.blocks.iter().flatten().all(|x| *x == 0.0));
}

#[test]
fn a_nonzero_amplitude_does_not_mark_the_output_silent() {
    let (node, _) = oscillator::<f32>(OscillatorWave::Saw, 1_000.0, 0.5);
    let script = vec![Step::new(100, Source::Silence, Source::Silence); 3];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    assert_eq!(rendered.silenced, 0);
}

#[test]
fn the_oscillator_does_not_report_idle_to_the_rig_at_any_amplitude() {
    for amplitude in [0.0, 0.5] {
        let (mut node, _) = oscillator::<f32>(OscillatorWave::Sine, 1_000.0, amplitude);
        let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
        rig.run(Samples::new(100), at(0)).unwrap();
        assert!(!rig.idle_reported());
    }
}

#[test]
fn a_write_to_the_amplitude_cell_is_heard_after_the_oscillator_has_been_silent() {
    let (node, controls) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 5 {
            controls.amplitude.store(Amplitude::new(1.0).unwrap());
        }
    });
    let script = vec![Step::new(64, Source::Silence, Source::Silence); 10];
    let rendered = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script);
    let blocks = rendered.blocks;
    assert_eq!(rendered.skipped, 0, "an oscillator is never skipped");
    assert!(blocks[..5].iter().flatten().all(|x| x.to_bits() == 0));
    assert!(blocks[5..].iter().flatten().any(|x| x.abs() > 0.5));
}

#[test]
fn the_phase_stays_where_it_was_while_the_amplitude_is_zero() {
    // Zero for the first block, then 0.5: the wave starts from its phase 0, as if it had just begun.
    let (node, controls) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.amplitude.store(Amplitude::new(0.5).unwrap());
        }
    });
    let script = vec![Step::new(48, Source::Silence, Source::Silence); 2];
    let blocks = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script).blocks;
    assert_eq!(blocks[1][0], 0.0);
    assert!((blocks[1][12] - 0.5).abs() < 1e-12);
}
