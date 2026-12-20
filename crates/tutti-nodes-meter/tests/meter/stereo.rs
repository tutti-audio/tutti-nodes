//! The stereo meter: the correlation, balance, mid and side of two channels.

use crate::support::{Played, frames};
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
    let (mut node, _, readings) = StereoMeter::<f64>::new();
    let mut played = Played::new(&mut node);
    played.play(frames(3.0), BLOCK, &signal, &[], |_| {});
    read(&readings)
}

/// Identical channels are fully correlated and centred, with the signal all in the mid: a constant
/// 0.5 in both reads a mid of 0.5 (-6.02 dB) and no side.
#[test]
fn identical_channels_are_correlated_centred_and_all_mid() {
    let (correlation, balance, mid, side) = run(|_, _| 0.5);
    assert!((correlation - 1.0).abs() < 1e-3, "{correlation}");
    assert!(balance.abs() < 1e-3, "{balance}");
    assert!((mid + 6.02).abs() <= 0.01, "{mid}");
    assert_eq!(side, f64::NEG_INFINITY);
}

/// Inverted channels cancel in a mono fold: a correlation of -1, no mid and all side.
#[test]
fn inverted_channels_are_anticorrelated_and_all_side() {
    let (correlation, balance, mid, side) = run(|channel, _| if channel == 0 { 0.5 } else { -0.5 });
    assert!((correlation + 1.0).abs() < 1e-3, "{correlation}");
    assert!(balance.abs() < 1e-3);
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

/// The stamp is the output frame the reading covers: the frames of a stretch of 16 that is not
/// complete are not in it, so a block that ends 5 frames into a stretch is stamped 5 frames short.
#[test]
fn the_stamp_leaves_out_the_frames_of_an_incomplete_stretch() {
    let (mut node, _, readings) = StereoMeter::<f64>::new();
    let mut played = Played::new(&mut node);
    played.block(37, &|_, _| 0.5, &[]);
    assert_eq!(readings.correlation.get().frame().get(), 32);
    played.block(11, &|_, _| 0.5, &[]);
    assert_eq!(readings.mid.get().frame().get(), 48);
}

/// A time input adds seconds to the cell: with the cell at 0 and the input at 0.1 s, a constant
/// reads `1 - 1/e` of its mid after 0.1 s.
#[test]
fn a_time_input_adds_seconds_to_the_cell() {
    let (mut node, controls, readings) = StereoMeter::<f64>::new();
    controls.time.store(tutti_units::Seconds::ZERO);
    let mut played = Played::new(&mut node);
    played.play(frames(0.1), BLOCK, &|_, _| 1.0, &[0.1], |_| {});
    let mid = readings.mid.get().value().unwrap().get();
    let want = 20.0 * (1.0 - (-1.0f64).exp()).log10();
    assert!((mid - want).abs() <= 0.05, "{mid} against {want}");
}
