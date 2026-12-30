//! The static curve at an analytic point, and the attack.

use crate::support::{OWN, blocks, compressor, samples, samples_unwired};
use tutti_graph_contract::{InputBlock, Source};
use tutti_nodes_dynamics::Key;

/// The level of a constant `x`, in dB.
fn level_db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// The gain reduction, in dB, of a compressor of threshold `threshold` and ratio `ratio` at a
/// steady level `level`, all in dB: the level over the threshold less what the ratio lets through.
fn reduction_db(level: f64, threshold: f64, ratio: f64) -> f64 {
    (level - threshold) * (1.0 - 1.0 / ratio)
}

#[test]
fn a_steady_level_over_the_threshold_is_cut_by_the_level_over_it_times_one_less_the_inverse_ratio()
{
    // A constant 0.5 is -6.02 dB, 11.98 dB over the threshold of -18 dB: at 4:1 the cut is 8.98 dB.
    let want = 0.5 * 10f64.powf(-reduction_db(level_db(0.5), -18.0, 4.0) / 20.0);
    let script = blocks(
        48,
        InputBlock::new(480, Source::Constant(0.5), Source::Silence),
    );
    for (path, out) in [
        (
            "explicit zeros",
            samples(compressor::<f64>(Key::Own).0, OWN, &script),
        ),
        (
            "marked silent",
            samples_unwired(compressor::<f64>(Key::Own).0, OWN, &script),
        ),
    ] {
        // 48 blocks of 480 frames are 480 attack time constants of 1 ms.
        let last = *out.last().unwrap();
        assert!(
            (last - want).abs() <= 1e-9 * want,
            "{path}: got {last}, want {want} within 1e-9 relative"
        );
    }
}

#[test]
fn a_level_under_the_threshold_passes_unchanged() {
    let script = blocks(
        8,
        InputBlock::new(480, Source::Constant(0.05), Source::Silence),
    );
    let out = samples_unwired(compressor::<f64>(Key::Own).0, OWN, &script);
    assert!(out.iter().all(|&x| x == 0.05), "{:?}", &out[..4]);
}

#[test]
fn the_gain_reduction_arrives_over_the_attack_time_constant() {
    // After one attack constant (48 frames) the cut has covered 1 - 1/e of its way.
    let script = blocks(
        1,
        InputBlock::new(480, Source::Constant(0.5), Source::Silence),
    );
    let out = samples_unwired(compressor::<f64>(Key::Own).0, OWN, &script);
    let full = reduction_db(level_db(0.5), -18.0, 4.0);
    let cut_at = |n: usize| -20.0 * (out[n] / 0.5).log10();
    let covered = cut_at(47) / full;
    let want = 1.0 - (-1.0f64).exp();
    assert!(
        (covered - want).abs() < 0.02,
        "covered {covered} of the cut after one time constant, want {want}"
    );
}
