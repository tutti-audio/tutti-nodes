//! The waves at figures the formulas give: a sine at 1 kHz at 48 kHz has a period of 48 frames.

use crate::support::{oscillator, play_plain};
use tutti_nodes_oscillator::OscillatorWave;

/// 1 kHz at 48 kHz: 48 frames to a cycle.
const PERIOD: usize = 48;

fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

fn one_kilohertz(wave: OscillatorWave, amplitude: f64) -> Vec<f64> {
    let (node, _) = oscillator::<f64>(wave, 1_000.0, amplitude);
    play_plain(node, 10 * PERIOD)
}

#[test]
fn a_sine_at_1_khz_at_48_khz_repeats_every_48_frames() {
    let out = one_kilohertz(OscillatorWave::Sine, 0.5);
    for n in 0..out.len() - PERIOD {
        near(
            out[n + PERIOD],
            out[n],
            1e-12,
            &format!("frame {n} one period on"),
        );
    }
    // No shorter period: the sample half a period on is the negative.
    for n in 0..PERIOD {
        near(
            out[n + PERIOD / 2],
            -out[n],
            1e-12,
            &format!("frame {n} half a period on"),
        );
    }
}

#[test]
fn a_sine_has_its_zero_at_frame_0_and_its_peak_at_the_amplitude_a_quarter_period_on() {
    let out = one_kilohertz(OscillatorWave::Sine, 0.5);
    near(out[0], 0.0, 1e-12, "frame 0");
    near(out[PERIOD / 4], 0.5, 1e-12, "the peak");
    near(out[3 * PERIOD / 4], -0.5, 1e-12, "the trough");
    let peak = out.iter().fold(0.0_f64, |peak, x| peak.max(x.abs()));
    near(peak, 0.5, 1e-12, "no sample past the amplitude");
}

#[test]
fn a_sine_follows_sin_two_pi_f_n_over_the_rate_at_every_frame() {
    let (node, _) = oscillator::<f64>(OscillatorWave::Sine, 1_234.5, 0.8);
    let out = play_plain(node, 2_000);
    for (n, y) in out.iter().enumerate() {
        let want = 0.8 * (std::f64::consts::TAU * 1_234.5 * n as f64 / 48_000.0).sin();
        near(*y, want, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn a_saw_rises_from_minus_amplitude_to_amplitude_over_a_period() {
    let out = one_kilohertz(OscillatorWave::Saw, 1.0);
    // `2p - 1`, away from the wrap where PolyBLEP corrects it.
    for (n, y) in out.iter().enumerate().take(PERIOD - 2).skip(2) {
        near(
            *y,
            2.0 * n as f64 / PERIOD as f64 - 1.0,
            1e-9,
            &format!("frame {n}"),
        );
    }
}

#[test]
fn a_square_is_plus_amplitude_for_half_a_period_then_minus() {
    let out = one_kilohertz(OscillatorWave::Square, 0.7);
    for n in 2..PERIOD / 2 - 2 {
        near(out[n], 0.7, 1e-9, &format!("frame {n}"));
        near(
            out[n + PERIOD / 2],
            -0.7,
            1e-9,
            &format!("frame {} ", n + PERIOD / 2),
        );
    }
}

#[test]
fn a_triangle_is_the_closed_form_one_minus_four_times_the_distance_from_half_away_from_its_corners()
{
    // `1 - 4|p - 1/2|` at p = n/48; PolyBLAMP changes only the frames next to a corner.
    let out = one_kilohertz(OscillatorWave::Triangle, 0.3);
    for n in [6, 12, 18, 30, 36, 42] {
        let p = n as f64 / PERIOD as f64;
        near(
            out[n],
            0.3 * (1.0 - 4.0 * (p - 0.5).abs()),
            1e-9,
            &format!("frame {n}"),
        );
    }
}

#[test]
fn a_frequency_above_nyquist_plays_at_nyquist_where_a_sine_is_zero_at_every_frame() {
    // At Nyquist the phase moves half a cycle a frame, so a sine from phase 0 is `sin(pi n)`.
    for hz in [24_000.0, 90_000.0] {
        let (node, _) = oscillator::<f64>(OscillatorWave::Sine, hz, 1.0);
        let out = play_plain(node, 64);
        assert!(out.iter().all(|y| y.abs() < 1e-9), "{hz} Hz: {out:?}");
    }
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place() {
    for wave in crate::support::WAVES {
        let (wide, _) = oscillator::<f64>(wave, 1_234.5, 0.8);
        let (narrow, _) = oscillator::<f32>(wave, 1_234.5, 0.8);
        let (wide, narrow) = (play_plain(wide, 4_800), play_plain(narrow, 4_800));
        let worst = wide
            .iter()
            .zip(&narrow)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        assert!(worst <= 1e-6, "{wave:?}: the widths differ by {worst}");
    }
}
