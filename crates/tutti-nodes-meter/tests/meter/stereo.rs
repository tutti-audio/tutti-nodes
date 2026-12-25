//! The stereo meter: the correlation, balance, mid and side of two channels.

use crate::support::{Played, frames, sine};
use tutti_nodes_meter::StereoMeter;

const BLOCK: usize = 480;

fn read(readings: &tutti_nodes_meter::StereoReadings) -> (f64, f64, f64, f64) {
    (
        readings.correlation.get().value().unwrap().get(),
        readings.balance.get().value().unwrap().get(),
        readings.mid.get().value().unwrap().get(),
        readings.side.get().value().unwrap().get(),
    )
}

fn run(signal: impl Fn(usize, u64) -> f64) -> (f64, f64, f64, f64) {
    let (mut node, controls) = StereoMeter::<f64>::new();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(3.0), BLOCK, &signal, &[], |_| {});
    read(&readings)
}

/// Identical channels are fully correlated and centred, with the signal all in the mid: a constant
/// 0.5 in both reads a mid of 0.5 (-6.02 dB) and no side.
#[test]
fn identical_channels_are_correlated_centred_and_all_mid() {
    let (correlation, balance, mid, side) = run(|_, _| 0.5);
    assert_eq!((correlation, balance), (1.0, 0.0));
    assert!((mid + 6.02).abs() <= 0.01, "{mid}");
    assert_eq!(side, f64::NEG_INFINITY);
}

/// Inverted channels cancel in a mono fold: a correlation of -1, no mid and all side.
#[test]
fn inverted_channels_are_anticorrelated_and_all_side() {
    let (correlation, balance, mid, side) = run(|channel, _| if channel == 0 { 0.5 } else { -0.5 });
    assert_eq!((correlation, balance), (-1.0, 0.0));
    assert_eq!(mid, f64::NEG_INFINITY);
    assert!((side + 6.02).abs() <= 0.01, "{side}");
}

/// A signal in the left channel only has the balance -1, no correlation, and half of it in the mid
/// and half in the side (levels 0.5 each for a constant 1.0).
#[test]
fn a_left_only_signal_balances_hard_left() {
    let (correlation, balance, mid, side) = run(|channel, _| if channel == 0 { 1.0 } else { 0.0 });
    assert!(correlation.abs() < 1e-3, "{correlation}");
    assert!((balance + 1.0).abs() < 1e-3, "{balance}");
    assert!(
        (mid + 6.02).abs() <= 0.01 && (side + 6.02).abs() <= 0.01,
        "{mid} {side}"
    );
}

/// Silence reads uncorrelated and centred with no mid and no side.
#[test]
fn silence_reads_neutral() {
    let (correlation, balance, mid, side) = run(|_, _| 0.0);
    assert_eq!((correlation, balance), (0.0, 0.0));
    assert_eq!((mid, side), (f64::NEG_INFINITY, f64::NEG_INFINITY));
}

/// Identical channels of a moving signal correlate at exactly 1 and inverted ones at exactly -1
/// whatever the blocks: the three sums of the two channels get the same targets up to their sign.
#[test]
fn a_sine_and_its_inverse_correlate_at_exactly_one_and_minus_one() {
    for sign in [1.0, -1.0] {
        let wave = sine(997.0, 0.0);
        let (correlation, balance, _, _) =
            run(move |channel, frame| wave(channel, frame) * if channel == 0 { 1.0 } else { sign });
        assert_eq!((correlation, balance), (sign, 0.0));
    }
}

/// The correlation is the one of the sums, so each part weighs by its level: after a loud part in
/// phase, an inverted part 20 dB under it of the same length leaves the correlation positive. With
/// a time of 0.1 s, a part of 1.0 for 0.5 s then `(0.1, -0.1)` for 0.1 s has
/// `cross / left = (e^-1 - 0.01 (1 - e^-1)) / (e^-1 + 0.01 (1 - e^-1))` of the sums.
#[test]
fn the_correlation_weighs_each_part_by_its_level() {
    let (mut node, controls) = StereoMeter::<f64>::new();
    let readings = controls.readings.clone();
    controls.time.store(tutti_units::Seconds::new(0.1));
    let mut played = Played::new(&mut node);
    played.play(frames(3.0), BLOCK, &|_, _| 1.0, &[], |_| {});
    let inverted = |channel: usize, _: u64| if channel == 0 { 0.1 } else { -0.1 };
    played.play(frames(0.1), BLOCK, &inverted, &[], |_| {});
    let (kept, new) = ((-1.0f64).exp(), 0.01 * (1.0 - (-1.0f64).exp()));
    let got = readings.correlation.get().value().unwrap().get();
    let want = (kept - new) / (kept + new);
    assert!((got - want).abs() < 1e-9, "{got} against {want}");
}

/// Silence after a signal lowers every sum alike: the levels fall and the correlation stays.
#[test]
fn silence_after_a_signal_keeps_its_correlation_and_lowers_its_levels() {
    let (mut node, controls) = StereoMeter::<f64>::new();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(3.0), BLOCK, &|_, _| 0.5, &[], |_| {});
    let loud = read(&readings);
    played.play(frames(0.5), BLOCK, &|_, _| 0.0, &[], |_| {});
    let after = read(&readings);
    assert_eq!((after.0, after.1), (1.0, 0.0));
    assert!(after.2 < loud.2 - 20.0, "{} after {}", after.2, loud.2);
}

/// The stamp is the output frame at the end of the block, whatever its length.
#[test]
fn the_stereo_reading_is_stamped_with_the_end_of_its_block() {
    let (mut node, controls) = StereoMeter::<f64>::new();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.block(37, &|_, _| 0.5, &[]);
    assert_eq!(readings.correlation.get().frame().get(), 37);
    played.block(11, &|_, _| 0.5, &[]);
    assert_eq!(readings.mid.get().frame().get(), 48);
}

/// A time input adds seconds to the cell: with the cell at 0 and the input at 0.1 s, a constant 1.0
/// has `1 - 1/e` of the mean square of its mid after 0.1 s, `10 log10 (1 - 1/e)` dB.
#[test]
fn a_time_input_adds_seconds_to_the_cell() {
    let (mut node, controls) = StereoMeter::<f64>::new();
    let readings = controls.readings.clone();
    controls.time.store(tutti_units::Seconds::ZERO);
    let mut played = Played::new(&mut node);
    played.play(frames(0.1), BLOCK, &|_, _| 1.0, &[0.1], |_| {});
    let mid = readings.mid.get().value().unwrap().get();
    let want = 10.0 * (1.0 - (-1.0f64).exp()).log10();
    assert!((mid - want).abs() <= 1e-9, "{mid} against {want}");
}
