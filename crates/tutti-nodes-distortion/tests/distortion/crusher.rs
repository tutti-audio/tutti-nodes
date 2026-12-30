//! The bit crusher: the levels it outputs, the sample-and-hold, and the controls.

use crate::support::{Kind, samples, script};
use tutti_buffers::ChannelMap;
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_nodes_distortion::BitCrusher;
use tutti_units::{BitDepth, HoldFactor};

/// A mono f64 crusher at `bits` and `hold`.
fn crusher(bits: f64, hold: f64) -> Instance<f64> {
    let (node, controls) = BitCrusher::<f64>::new(ChannelMap::MONO);
    controls.bits.store(BitDepth::new(bits).unwrap());
    controls.hold.store(HoldFactor::new(hold).unwrap());
    Instance::new(node)
}

/// `x` through a quantizer of `q` levels a unit, ties to even, kept in -1..=1.
fn quantized(x: f64, q: f64) -> f64 {
    ((x * q).round_ties_even() / q).clamp(-1.0, 1.0)
}

#[test]
fn every_output_is_a_whole_number_of_steps_of_two_to_the_one_minus_bits() {
    // 3 bits: a step of 0.25, 9 levels over -1..=1; noise of amplitude 1 reaches all of them.
    let out = samples(
        crusher(3.0, 1.0),
        Kind::Crusher,
        &script(8, 480, Source::Noise(1.0), Source::Silence),
    );
    assert!(
        out.iter()
            .all(|y| (y * 4.0).fract() == 0.0 && y.abs() <= 1.0)
    );
    let mut seen: Vec<i32> = out.iter().map(|y| (y * 4.0) as i32).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, (-4..=4).collect::<Vec<_>>());
    // A fractional depth has the step 2^(1 - b): 2.5 bits is 2^-1.5 of a unit.
    let out = samples(
        crusher(2.5, 1.0),
        Kind::Crusher,
        &script(2, 480, Source::Noise(1.0), Source::Silence),
    );
    let step = 2.0f64.powf(-1.5);
    // The ends of the range are levels too (a value past the last step is kept at plus or minus 1).
    assert!(
        out.iter()
            .all(|y| y.abs() == 1.0 || ((y / step).round() - y / step).abs() < 1e-12)
    );
}

#[test]
fn a_value_is_rounded_to_the_nearest_level_and_a_tie_goes_to_the_even_one() {
    // 3 bits: 0.3 is nearest to 0.25 and 0.125 is halfway between 0 and 0.25: the even level, 0.
    let out = samples(
        crusher(3.0, 1.0),
        Kind::Crusher,
        &script(1, 8, Source::Constant(0.3), Source::Silence),
    );
    assert_eq!(out[7], 0.25);
    let out = samples(
        crusher(3.0, 1.0),
        Kind::Crusher,
        &script(1, 8, Source::Constant(0.125), Source::Silence),
    );
    assert_eq!(out[7], 0.0);
}

#[test]
fn each_captured_value_lasts_for_the_hold_rounded_to_a_whole_number_of_frames() {
    // A sine of 23 frames a cycle at 8 bits, repeated for 4 frames: frame n reads input frame
    // 4 floor(n / 4); a hold of 2.5 is 2 frames (ties to even) and of 2.6 is 3.
    for (hold, frames) in [(4.0, 4usize), (2.5, 2), (2.6, 3)] {
        let out = samples(
            crusher(8.0, hold),
            Kind::Crusher,
            &script(4, 64, Source::Sine(1.0 / 23.0), Source::Silence),
        );
        for (n, &y) in out.iter().enumerate() {
            let captured = (n / frames * frames) as f64;
            let want = quantized((std::f64::consts::TAU * captured / 23.0).sin(), 128.0);
            assert_eq!(y, want, "hold {hold}, frame {n}");
        }
    }
}

#[test]
fn the_control_inputs_add_bits_and_double_the_hold_by_octaves() {
    // 3 bits plus 1 on the depth input is 4 bits (a step of 0.125); a hold of 1 plus 2 octaves is 4.
    let step = InputBlock::new(64, Source::Sine(1.0 / 23.0), Source::Silence)
        .with_control(0, Source::Constant(1.0))
        .with_control(1, Source::Constant(2.0));
    let out = samples(crusher(3.0, 1.0), Kind::Crusher, &[step; 4]);
    for (n, &y) in out.iter().enumerate() {
        let captured = (n / 4 * 4) as f64;
        let want = quantized((std::f64::consts::TAU * captured / 23.0).sin(), 8.0);
        assert_eq!(y, want, "frame {n}");
    }
}

#[test]
fn the_depth_and_the_hold_are_kept_in_their_ranges() {
    // 40 bits is 32: a step of 2^-31, so 0.3 passes to within it; a depth under 1 is 1 bit.
    let out = samples(
        crusher(32.0, 1.0),
        Kind::Crusher,
        &script(1, 8, Source::Constant(0.3), Source::Silence),
    );
    assert!((out[7] - 0.3).abs() <= 2.0f64.powi(-32));
    let step = InputBlock::new(8, Source::Constant(0.3), Source::Silence)
        .with_control(0, Source::Constant(-100.0));
    let out = samples(crusher(3.0, 1.0), Kind::Crusher, &[step]);
    // One bit has the levels -1, 0 and 1; 0.3 rounds to 0.
    assert_eq!(out[7], 0.0);
}
