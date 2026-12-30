//! What every source of the family but the existing oscillator shares: the checks every node
//! passes and the silence of an amplitude of zero.

use crate::support::{SOURCES, source};
use tutti_buffers::Float;
use tutti_graph_contract::{
    InputBlock, Source, f32_agrees_with_f64, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_units::Amplitude;

/// A source whose amplitude moves to a new value before every block.
fn moving<F: Float>(
    which: usize,
) -> (
    tutti_graph_contract::Instance<F>,
    tutti_graph_contract::Shape,
) {
    let (instance, shape, _) = source::<F>(which, 0.5, |block, amplitude| {
        amplitude.store(Amplitude::new(0.25 * (1 + block % 4) as f64).unwrap());
    });
    (instance, shape)
}

fn every_check<F: Float>() {
    let config = RenderConfig::default();
    for which in 0..SOURCES.len() {
        let make = || moving::<F>(which).0;
        let shape = moving::<F>(which).1;
        writes_every_output_sample(make, shape, config).unwrap();
        non_finite_input_does_not_latch(make, shape, config).unwrap();
        silent_control_equals_knob(make, shape, config).unwrap();
        output_does_not_depend_on_the_cut(make, shape, config).unwrap();
        process_does_not_allocate(make, shape, config).unwrap();
    }
}

#[test]
fn every_source_passes_the_checks_at_f32() {
    every_check::<f32>();
}

#[test]
fn every_source_passes_the_checks_at_f64() {
    every_check::<f64>();
}

#[test]
fn the_two_widths_play_the_same_wavetable() {
    // The wavetable is a smooth sum of low harmonics; a chaotic orbit doubles its distance from
    // the other width's every few steps, so the others are not compared.
    let shape = moving::<f32>(2).1;
    f32_agrees_with_f64(
        || moving::<f32>(2).0,
        || moving::<f64>(2).0,
        shape,
        RenderConfig::default(),
        None,
        1e-4,
    )
    .unwrap();
}

#[test]
fn a_sounding_source_is_never_skipped_whatever_its_control_inputs_do() {
    for (which, name) in SOURCES.into_iter().enumerate() {
        let shape = moving::<f32>(which).1;
        let step = |control| InputBlock::new(64, Source::Silence, control);
        let mut script = vec![step(Source::Silence); 30];
        script.extend(vec![step(Source::Noise(0.2)); 10]);
        script.extend(vec![step(Source::Silence); 30]);
        let summary = idle_is_honest(
            || moving::<f32>(which).0,
            shape,
            RenderConfig::default(),
            &script,
        )
        .unwrap();
        assert_eq!(summary.skipped, 0, "{}", name);
    }
}

#[test]
fn an_amplitude_of_zero_writes_positive_zero_and_marks_the_output_silent() {
    for (which, name) in SOURCES.into_iter().enumerate() {
        let (instance, shape, _) = source::<f32>(which, 0.0, |_, _| {});
        let script = vec![InputBlock::new(100, Source::Silence, Source::Silence); 3];
        let rendered = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
        // The first call marks its output and reports; the other two blocks are skipped.
        assert_eq!((rendered.silenced, rendered.skipped), (1, 2), "{name}");
        assert!(
            rendered.blocks.iter().flatten().all(|x| x.to_bits() == 0),
            "{name}"
        );
    }
}

#[test]
fn an_amplitude_of_zero_with_sound_on_the_amplitude_input_is_not_marked_silent() {
    for (which, name) in SOURCES.into_iter().enumerate() {
        let (instance, shape, at) = source::<f32>(which, 0.0, |_, _| {});
        let script = vec![
            InputBlock::new(100, Source::Silence, Source::Silence)
                .with_control(at, Source::Noise(1.0));
            3
        ];
        let rendered = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
        assert_eq!(rendered.silenced, 0, "{}", name);
    }
}

#[test]
fn a_nonzero_amplitude_does_not_mark_the_output_silent() {
    for (which, name) in SOURCES.into_iter().enumerate() {
        let (instance, shape, _) = source::<f32>(which, 0.5, |_, _| {});
        let script = vec![InputBlock::new(100, Source::Silence, Source::Silence); 3];
        let rendered = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
        assert_eq!(rendered.silenced, 0, "{}", name);
    }
}

#[test]
fn a_write_to_the_amplitude_cell_is_heard_after_a_source_has_been_silent() {
    for (which, name) in SOURCES.into_iter().enumerate() {
        let (instance, shape, _) = source::<f64>(which, 0.0, |block, amplitude| {
            if block == 5 {
                amplitude.store(Amplitude::new(1.0).unwrap());
            }
        });
        let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 10];
        let rendered = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
        // Block 0 reports, and the write before block 5 wakes the node.
        assert_eq!(rendered.skipped, 4, "{name}");
        assert!(
            rendered.blocks[..5]
                .iter()
                .flatten()
                .all(|x| x.to_bits() == 0),
            "{name}"
        );
        assert!(
            rendered.blocks[5..]
                .iter()
                .flatten()
                .any(|x| x.abs() > 0.05),
            "{name}"
        );
    }
}
