//! The pulse oscillator: the levels and the mean of a pulse of a stated width, and its width and
//! frequency control inputs.

use crate::support::{RATE, play_shaped, play_unwired};
use tutti_nodes_contract::{Shape, Source, assert_near};
use tutti_nodes_oscillator::PulseOscillator;
use tutti_units::{Amplitude, Hz, Normalized};

const SHAPE: Shape = Shape {
    signals: 0,
    controls: 3,
};

/// 48 samples a cycle.
const HZ: f64 = RATE / 48.0;

fn pulse(width: f64) -> PulseOscillator<f64> {
    PulseOscillator::new(
        Hz::new(HZ),
        Amplitude::new(0.5).unwrap(),
        Normalized::clamped(width),
    )
    .0
}

fn mean(cycles: &[f64]) -> f64 {
    cycles.iter().sum::<f64>() / cycles.len() as f64
}

#[test]
fn a_pulse_is_high_for_its_width_of_the_cycle_and_has_a_mean_of_twice_the_width_less_one() {
    let out = play_unwired(pulse(0.25), SHAPE, 480);
    for cycle in 1..10 {
        let at = |n: usize| out[cycle * 48 + n];
        // High for the first 12 samples and low after, away from the two edges.
        assert_near(at(6), 0.5, 1e-9, "inside the pulse");
        assert_near(at(30), -0.5, 1e-9, "outside the pulse");
    }
    assert_near(mean(&out[48..]), (2.0 * 0.25 - 1.0) * 0.5, 1e-9, "mean");
}

#[test]
fn a_width_input_adds_to_the_width() {
    let controls = [Source::Silence, Source::Silence, Source::Constant(0.5)];
    let out = play_shaped(pulse(0.25), SHAPE, 10, 48, &controls);
    assert_near(mean(&out[48..]), (2.0 * 0.75 - 1.0) * 0.5, 1e-9, "mean");
}

#[test]
fn a_width_input_is_read_at_every_frame() {
    // The input takes the width from 0.25 past 1 at frame 500: from that frame on the wave is a
    // constant at its amplitude, in the middle of a block and of a cycle.
    let controls = [Source::Silence, Source::Silence, Source::Step(500)];
    let out = play_shaped(pulse(0.25), SHAPE, 10, 128, &controls);
    assert_near(out[499], -0.5, 1e-9, "the frame before");
    assert!(out[500..].iter().all(|&y| y == 0.5), "{:?}", &out[500..504]);
}

#[test]
fn a_frequency_input_of_plus_one_octave_halves_the_period_of_a_pulse() {
    let controls = [Source::Constant(1.0)];
    let out = play_shaped(pulse(0.5), SHAPE, 10, 48, &controls);
    for n in [6, 30, 54] {
        assert_near(out[n], if n % 24 < 12 { 0.5 } else { -0.5 }, 1e-9, "level");
    }
}
