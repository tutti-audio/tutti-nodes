//! Silence: an amplitude of zero writes `+0.0`, marks the output and reports idle, so that the node is
//! skipped until something wakes it.

use crate::support::{SHAPE, oscillator};
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_oscillator::OscillatorWave;
use tutti_units::Amplitude;

#[test]
fn an_amplitude_of_zero_writes_positive_zero_and_marks_the_output_silent() {
    let (node, _) = oscillator::<f32>(OscillatorWave::Saw, 1_000.0, 0.0);
    let script = vec![InputBlock::new(100, Source::Silence, Source::Silence); 3];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    // The first call marks its output and reports; the other two blocks are skipped.
    assert_eq!((rendered.silenced, rendered.skipped), (1, 2));
    assert!(rendered.blocks.iter().flatten().all(|x| x.to_bits() == 0));
}

#[test]
fn an_amplitude_of_zero_with_sound_on_the_amplitude_input_is_not_marked_silent() {
    let (node, _) = oscillator::<f32>(OscillatorWave::Saw, 1_000.0, 0.0);
    let script = vec![
        InputBlock::new(100, Source::Silence, Source::Silence)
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
    let script = vec![InputBlock::new(100, Source::Silence, Source::Silence); 3];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    assert_eq!(rendered.silenced, 0);
}

#[test]
fn a_write_to_the_amplitude_cell_is_heard_after_the_oscillator_has_been_silent() {
    let (node, controls) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 5 {
            controls.amplitude.store(Amplitude::new(1.0).unwrap());
        }
    });
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 10];
    let rendered = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script);
    let blocks = rendered.blocks;
    // Block 0 reports, and the write before block 5 wakes the node.
    assert_eq!(rendered.skipped, 4);
    assert!(blocks[..5].iter().flatten().all(|x| x.to_bits() == 0));
    assert!(blocks[5..].iter().flatten().any(|x| x.abs() > 0.5));
}

#[test]
fn the_phase_stays_where_it_was_while_the_amplitude_is_zero() {
    // Zero for the first block of 50 frames, then 0.5: the wave starts from its phase 0, as if it
    // had just begun (50 frames of 1 kHz is not a whole number of cycles).
    let (node, controls) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.amplitude.store(Amplitude::new(0.5).unwrap());
        }
    });
    let script = vec![InputBlock::new(50, Source::Silence, Source::Silence); 2];
    let blocks = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script).blocks;
    assert_eq!(blocks[1][0], 0.0);
    assert!((blocks[1][12] - 0.5).abs() < 1e-12);
}
