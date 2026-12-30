//! The waveshaper at points whose value is known from its curve: a static transfer, the symmetry of
//! the odd curves and the harmonics of a sine, the drive control and its range.

use crate::support::{Kind, amplitude, samples, script};
use tutti_buffers::ChannelMap;
use tutti_dsp_nonlinear::{Curve, Waveshape, WaveshaperControls};
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_nodes_distortion::Waveshaper;
use tutti_units::Drive;

/// A mono f64 waveshaper of `curve` with its drive cell at `drive`, and its kind.
fn waveshaper_with_kind(curve: Curve, drive: f64) -> (Instance<f64>, Kind) {
    let shape = Waveshape::new(curve);
    let (shaper, controls) = Waveshaper::<f64>::new(ChannelMap::MONO, shape, None);
    controls.drive.store(Drive::new(drive));
    (Instance::new(shaper), Kind::Shaper(shape))
}

/// The output of a mono waveshaper of `curve` at `drive` for the constant `x`, in its last frame.
fn constant_output(curve: Curve, drive: f64, x: f64) -> f64 {
    let (instance, kind) = waveshaper_with_kind(curve, drive);
    samples(
        instance,
        kind,
        &script(1, 8, Source::Constant(x), Source::Silence),
    )[7]
}

#[test]
fn tanh_of_half_at_drive_2_is_tanh_of_1() {
    // tanh(2 * 0.5) = tanh(1).
    let y = constant_output(Curve::Tanh, 2.0, 0.5);
    assert!((y - 0.761_594_155_955_764_9).abs() < 1e-15, "{y}");
}

#[test]
fn the_other_curves_take_their_values_at_stated_points() {
    // Atan: 2/pi * atan(pi/2 * 0.5), with unit slope at the origin.
    assert!((constant_output(Curve::Atan, 1.0, 0.5) - 0.423_844_733_191_361_6).abs() < 1e-15);
    // Softsign: x / (1 + |x|) at 1 is 1/2.
    assert_eq!(constant_output(Curve::Softsign, 1.0, 1.0), 0.5);
    // The hard clip stops at 1: 0.75 * 2 = 1.5.
    assert_eq!(constant_output(Curve::HardClip, 2.0, 0.75), 1.0);
    // The triangle fold turns back at 1: u = 1.5 gives 2 - 1.5, and u = 3.5 gives 3.5 - 4.
    assert_eq!(constant_output(Curve::TriangleFold, 3.0, 0.5), 0.5);
    assert_eq!(constant_output(Curve::TriangleFold, 7.0, 0.5), -0.5);
    // A staircase of 4 levels per unit: 0.3 rounds to 1/4 and 0.4 to 2/4.
    assert_eq!(constant_output(Curve::Crush, 4.0, 0.3), 0.25);
    assert_eq!(constant_output(Curve::Crush, 4.0, 0.4), 0.5);
    // The asymmetric saturator bends the positive half and clips the negative one.
    assert!((constant_output(Curve::TanhClip, 1.0, 0.5) - 0.462_117_157_260_009_74).abs() < 1e-15);
    assert_eq!(constant_output(Curve::TanhClip, 1.0, -0.5), -0.5);
}

#[test]
fn every_odd_curve_gives_the_negative_for_the_negative_input_and_zero_for_zero() {
    for curve in [
        Curve::Tanh,
        Curve::Atan,
        Curve::Softsign,
        Curve::HardClip,
        Curve::TriangleFold,
        Curve::Crush,
        Curve::SoftCrush,
    ] {
        for x in [0.1, 0.3, 0.77] {
            // Exact up to the last place of the staircase's smoothstep.
            let (down, up) = (
                constant_output(curve, 3.0, -x),
                constant_output(curve, 3.0, x),
            );
            assert!(
                (down + up).abs() < 1e-14,
                "{curve:?} at {x}: {down} and {up}"
            );
        }
        assert_eq!(constant_output(curve, 3.0, 0.0), 0.0, "{curve:?}");
    }
}

/// A sine of 1/64 cycles per frame through a mono waveshaper of `curve` at `drive`, in 8 blocks of
/// 512 frames; the amplitude of each of the first harmonics, from the second up, in the last 512
/// frames (whole cycles of each).
fn harmonics(curve: Curve, drive: f64) -> (Vec<f64>, Vec<f64>) {
    let (instance, kind) = waveshaper_with_kind(curve, drive);
    let out = samples(
        instance,
        kind,
        &script(8, 512, Source::Sine(1.0 / 64.0), Source::Silence),
    );
    let level = |k: f64| amplitude(&out, k / 64.0, 512);
    (
        (1..=6).map(|k| level(f64::from(k))).collect(),
        vec![out.iter().sum::<f64>() / out.len() as f64],
    )
}

#[test]
fn a_sine_through_an_odd_curve_gains_odd_harmonics_only() {
    let (levels, _) = harmonics(Curve::Tanh, 3.0);
    // The 1st and 3rd and 5th are there, the 2nd, 4th and 6th are as exact zeros as f64 has.
    assert!(
        levels[0] > 0.9 && levels[2] > 0.05 && levels[4] > 0.005,
        "{levels:?}"
    );
    for even in [1, 3, 5] {
        assert!(
            levels[even] < 1e-12,
            "harmonic {}: {}",
            even + 1,
            levels[even]
        );
    }
}

#[test]
fn the_asymmetric_curve_makes_the_second_harmonic_and_the_offset_of_its_cubic_term() {
    // For u = A d small, tanh(u) - u^3 / 3 on the positive half: the second harmonic is
    // 4 u^3 / (15 pi) and the mean is -2 u^3 / (9 pi).
    let u: f64 = 0.1;
    let (levels, mean) = harmonics(Curve::TanhClip, u);
    let second = 4.0 * u.powi(3) / (15.0 * std::f64::consts::PI);
    let offset = -2.0 * u.powi(3) / (9.0 * std::f64::consts::PI);
    assert!(
        (levels[1] / second - 1.0).abs() < 0.03,
        "{} against {second}",
        levels[1]
    );
    assert!(
        (mean[0] / offset - 1.0).abs() < 0.03,
        "{} against {offset}",
        mean[0]
    );
}

#[test]
fn a_control_input_moves_the_drive_in_octaves() {
    // +1 octave is a drive of 2, and -1 octave of 1/2.
    for (offset, drive) in [(1.0, 2.0f64), (-1.0, 0.5)] {
        let (instance, kind) = waveshaper_with_kind(Curve::Tanh, 1.0);
        let out = samples(
            instance,
            kind,
            &script(1, 8, Source::Constant(0.5), Source::Constant(offset)),
        );
        assert!(
            (out[7] - (drive * 0.5).tanh()).abs() < 1e-15,
            "{offset}: {}",
            out[7]
        );
    }
}

#[test]
fn the_drive_is_read_at_every_frame() {
    // A control input at 0 octaves before frame 20 and +1 from it: the drive 1, then 2.
    let (instance, kind) = waveshaper_with_kind(Curve::Tanh, 1.0);
    let step = InputBlock::new(64, Source::Constant(0.5), Source::Step(20));
    let out = samples(instance, kind, &[step]);
    assert!((out[19] - 0.5f64.tanh()).abs() < 1e-15);
    assert!((out[20] - 1.0f64.tanh()).abs() < 1e-15);
}

#[test]
fn a_drive_below_zero_reads_as_zero_and_one_past_the_dsps_largest_reads_as_the_largest() {
    // Below 0 the drive is 0. Past a quarter of the largest f32 a drive reads as that: softsign
    // of a drive of the largest times 0.5 is within 1e-37 of 1, where the control stopped at 1000
    // gave 500 / 501.
    assert_eq!(constant_output(Curve::Tanh, -3.0, 0.5), 0.0);
    let largest = constant_output(Curve::Softsign, WaveshaperControls::MAX_DRIVE.get(), 0.5);
    assert!((largest - 1.0).abs() < 1e-30, "{largest}");
    let past = constant_output(Curve::Softsign, 1e300, 0.5);
    assert_eq!(past, largest);
}

#[test]
fn a_drive_of_a_thousand_is_not_the_largest() {
    // softsign(1000 * 0.5) = 500 / 501.
    let y = constant_output(Curve::Softsign, 1_000.0, 0.5);
    assert!((y - 500.0 / 501.0).abs() < 1e-12, "{y}");
}
