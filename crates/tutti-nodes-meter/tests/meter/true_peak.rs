//! The true-peak meter: the inter-sample peak of BS.1770-5 Annex 2, the hold and the reset.

use crate::support::{Played, frames};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_nodes_meter::TruePeakMeter;

const BLOCK: usize = 480;

/// A tone at a quarter of the sample rate whose samples all fall 45 degrees from its peaks.
fn quarter_tone(_: usize, frame: u64) -> f64 {
    (FRAC_PI_2 * frame as f64 + FRAC_PI_4).sin()
}

/// The inter-sample-peak test of Annex 2, Attachment 1: "a 3 dB under-read for an
/// unfortunately-phased tone at a quarter of the sampling frequency". The samples of a full-scale
/// tone at 45 degrees peak at -3.01 dBFS, and the meter reads the tone's own 0 dB TP.
#[test]
fn a_tone_with_samples_45_degrees_from_its_peaks_reads_0_db_tp_not_minus_3() {
    let samples = (0..4).map(|n| quarter_tone(0, n).abs()).fold(0.0, f64::max);
    assert!((20.0 * samples.log10() + 3.01).abs() < 1e-3);
    let (mut node, controls) = TruePeakMeter::<f64>::new(ChannelMap::MONO);
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(0.1), BLOCK, &quarter_tone, &[], |_| {});
    let got = readings.peak.get().value().unwrap().get();
    assert!(got.abs() <= 0.1, "{got} dB TP");
}

/// The peak is kept across silence and across channels: the largest of the two reads, and stays.
#[test]
fn the_largest_peak_of_any_channel_is_kept_through_silence() {
    let (mut node, controls) = TruePeakMeter::<f64>::new(ChannelMap::STEREO);
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    let right_half = |channel: usize, frame: u64| {
        if channel == 1 && frame < 100 {
            0.5 * quarter_tone(0, frame)
        } else {
            0.0
        }
    };
    played.play(frames(0.5), BLOCK, &right_half, &[], |_| {});
    let kept = readings.peak.get().value().unwrap().get();
    assert!((kept + 6.02).abs() <= 0.1, "{kept} dB TP");
}

/// Each channel reads its own true peak: a full-scale sine at a quarter of the sample rate, whose
/// samples fall 45 degrees from its peaks, reads 0 dB TP, the same at half the amplitude -6.02 dB
/// TP and a silent channel `-inf`; `peak` is the largest.
#[test]
fn each_channel_reads_the_true_peak_of_its_own_full_scale_sine() {
    let (mut node, controls) =
        TruePeakMeter::<f64>::new(ChannelMap::Discrete(ChannelCount::clamped(3)));
    let readings = controls.readings.clone();
    let mut played = Played::new(&mut node);
    let levels = |channel: usize, frame: u64| [1.0, 0.5, 0.0][channel] * quarter_tone(0, frame);
    played.play(frames(0.1), BLOCK, &levels, &[], |_| {});
    let read = |c| readings.channel(c).unwrap().value().unwrap().get();
    assert_eq!(readings.channels(), 3);
    assert!(read(0).abs() <= 0.1, "{}", read(0));
    assert!((read(1) + 6.02).abs() <= 0.1, "{}", read(1));
    assert_eq!(read(2), f64::NEG_INFINITY);
    assert_eq!(readings.channel(3), None);
    assert_eq!(readings.peak.get().value().unwrap().get(), read(0));
    controls.reset.request();
    played.play(frames(0.1), BLOCK, &|_, _| 0.0, &[], |_| {});
    assert_eq!([read(0), read(1)], [f64::NEG_INFINITY; 2]);
}

/// A reset clears the hold: a quieter signal after it reads its own peak, and silence reads `-inf`.
#[test]
fn a_reset_clears_the_hold() {
    let (mut node, controls) = TruePeakMeter::<f64>::new(ChannelMap::MONO);
    let readings = controls.readings.clone();
    let mut played = Played::new(&mut node);
    played.play(frames(0.1), BLOCK, &quarter_tone, &[], |_| {});
    controls.reset.request();
    played.play(frames(0.1), BLOCK, &|_, _| 0.0, &[], |_| {});
    assert_eq!(
        readings.peak.get().value().unwrap().get(),
        f64::NEG_INFINITY
    );
    let half = |channel: usize, frame: u64| 0.5 * quarter_tone(channel, frame);
    played.play(frames(0.1), BLOCK, &half, &[], |_| {});
    let got = readings.peak.get().value().unwrap().get();
    assert!((got + 6.02).abs() <= 0.1, "{got} dB TP");
}

/// The reading is stamped with the output frame at the end of the block.
#[test]
fn the_reading_is_stamped_with_the_output_frame_at_the_end_of_the_block() {
    let (mut node, controls) = TruePeakMeter::<f64>::new(ChannelMap::MONO);
    let readings = controls.readings;
    let mut played = Played::new(&mut node).aligned(100, 36);
    played.block(BLOCK, &quarter_tone, &[]);
    assert_eq!(readings.peak.get().frame().get(), 64 + BLOCK as u64);
}
