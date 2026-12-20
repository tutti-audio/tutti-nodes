//! The checks every node passes, for every wave at both widths.

use crate::support::{SHAPE, WAVES, oscillator};
use tutti_buffers::Float;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Source, Step, f32_agrees_with_f64, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_cell,
    writes_every_output_sample,
};
use tutti_nodes_oscillator::OscillatorWave;
use tutti_units::{Amplitude, Hz};

/// An oscillator whose frequency and amplitude move to a new value before every block.
fn moving<F: Float>(wave: OscillatorWave) -> Instance<F> {
    let (node, controls) = oscillator::<F>(wave, 440.0, 0.5);
    Instance::new(node).with_tweak(move |block| {
        controls
            .frequency
            .store(Hz::new(100.0 * (1 + block % 9) as f64));
        controls
            .amplitude
            .store(Amplitude::new(0.25 * (1 + block % 4) as f64).unwrap());
    })
}

fn every_check<F: Float>() {
    let config = RenderConfig::default();
    for wave in WAVES {
        let make = || moving::<F>(wave);
        writes_every_output_sample(make, SHAPE, config);
        non_finite_input_does_not_latch(make, SHAPE, config);
        silent_control_equals_cell(make, SHAPE, config);
        output_does_not_depend_on_the_cut(make, SHAPE, config);
        process_does_not_allocate(make, SHAPE, config);
    }
}

#[test]
fn every_wave_passes_the_checks_at_f32() {
    every_check::<f32>();
}

#[test]
fn every_wave_passes_the_checks_at_f64() {
    every_check::<f64>();
}

/// The bound on the difference of the f32 and f64 output of a sine or a triangle of amplitude at
/// most 1 while its cells move: a few units in the last place of an f32 at the phase it has run to.
/// A saw or a square has an edge that may fall one frame apart in the two widths, so they are not
/// compared.
const WIDTH_BOUND: f64 = 1e-4;

#[test]
fn the_two_widths_play_the_same_sine_and_triangle() {
    let config = RenderConfig::default();
    for wave in [OscillatorWave::Sine, OscillatorWave::Triangle] {
        f32_agrees_with_f64(
            || moving::<f32>(wave),
            || moving::<f64>(wave),
            SHAPE,
            config,
            WIDTH_BOUND,
        );
    }
}

#[test]
fn a_source_with_no_signal_input_is_honest_about_idle_and_is_never_skipped() {
    let step = |control| Step::new(64, Source::Silence, control);
    let mut script = vec![step(Source::Silence); 30];
    script.extend(vec![step(Source::Noise(0.2)); 10]);
    script.extend(vec![step(Source::Silence); 30]);
    for wave in WAVES {
        let summary = idle_is_honest(
            || moving::<f32>(wave),
            SHAPE,
            RenderConfig::default(),
            &script,
        );
        assert_eq!(summary.skipped, 0, "{wave:?}");
    }
}
