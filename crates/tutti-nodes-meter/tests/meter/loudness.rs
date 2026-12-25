//! The loudness meter: the figures of ITU-R BS.1770-5 and EBU Tech 3341 and 3342 through the node,
//! the windows, the gates, the once-a-second readings, the channel weights and the reset.

use crate::support::{Played, frames, sine, sine_in};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
use tutti_buffers::{ChannelMap, SoundSystem};
use tutti_nodes_meter::{LoudnessMeter, LoudnessReadings, Reading};

const BLOCK: usize = 480;

fn lufs(reading: Reading<tutti_units::Db>) -> f64 {
    reading.value().expect("a reading").get()
}

fn read(readings: &LoudnessReadings) -> [f64; 3] {
    [
        lufs(readings.momentary.get()),
        lufs(readings.short_term.get()),
        lufs(readings.integrated.get()),
    ]
}

/// BS.1770-5 Annex 1: "If a 0 dB FS, 1 kHz (997 Hz to be exact) sine wave is applied to the left,
/// centre, or right channel input, the indicated loudness will equal -3.01 LKFS."
#[test]
fn a_full_scale_997_hz_sine_in_one_channel_reads_minus_3_01_lkfs() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::MONO).unwrap();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(5.0), BLOCK, &sine(997.0, 0.0), &[], |_| {});
    for got in read(&readings) {
        assert!((got + 3.01).abs() <= 0.02, "{got} LKFS");
    }
}

/// EBU Tech 3341, the first test signal: a stereo sine at -23.0 dBFS in both channels reads -23.0
/// LUFS, momentary, short-term and integrated, within the standard's 0.1 LU. (A sine at `level` dBFS
/// in both channels reads `level` LUFS: 3.01 dB more than in one, less the weighting's 0.691 plus its
/// gain of 0.691 dB at 997 Hz.)
#[test]
fn a_stereo_sine_at_minus_23_dbfs_reads_minus_23_lufs() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::STEREO).unwrap();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(20.0), BLOCK, &sine(997.0, -23.0), &[], |_| {});
    for got in read(&readings) {
        assert!((got + 23.0).abs() <= 0.1, "{got} LUFS");
    }
}

/// The relative gate of BS.1770-5 eq. 6, as Tech 3341 tests it: a quiet part 30 dB under a loud one
/// (the 10 LU gate leaves it out) does not move the integrated loudness off the loud part's -23.0
/// LUFS, while the momentary loudness has followed it down to -53.0.
#[test]
fn a_part_30_db_under_the_rest_is_gated_out_of_the_integrated_loudness() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::STEREO).unwrap();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(30.0), BLOCK, &sine(997.0, -23.0), &[], |_| {});
    played.play(frames(10.0), BLOCK, &sine(997.0, -53.0), &[], |_| {});
    let [momentary, short_term, integrated] = read(&readings);
    assert!((momentary + 53.0).abs() <= 0.1, "{momentary} LUFS");
    assert!((short_term + 53.0).abs() <= 0.1, "{short_term} LUFS");
    assert!((integrated + 23.0).abs() <= 0.1, "{integrated} LUFS");
}

/// EBU Tech 3342 V4, table 1, case 1: two stereo tones of 20 s, 10 LU apart (-20 and -30 dBFS), have
/// a loudness range of 10 LU within the standard's 1 LU.
#[test]
fn two_tones_10_lu_apart_have_a_range_of_10_lu() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::STEREO).unwrap();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(20.0), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    played.play(frames(20.0), BLOCK, &sine(997.0, -30.0), &[], |_| {});
    let range = lufs(readings.range.get());
    assert!((range - 10.0).abs() <= 1.0, "{range} LU");
}

/// The windows report when they are full (EBU Tech 3341): no momentary loudness before 400 ms, no
/// short-term before 3 s, and no integrated loudness before the first gating block is over the
/// absolute gate.
#[test]
fn the_windows_report_when_they_are_full() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::MONO).unwrap();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    assert_eq!(readings.momentary.get().value(), None);
    played.play(frames(0.3), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    assert_eq!(readings.momentary.get().value(), None);
    played.play(frames(0.2), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    assert!(readings.momentary.get().value().is_some());
    assert_eq!(readings.short_term.get().value(), None);
    played.play(frames(2.5), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    assert!(readings.short_term.get().value().is_some());
}

/// The integrated loudness, the range and the dropped count are written once per second of output
/// frames, by the block that reaches a new second; the momentary loudness every block.
#[test]
fn the_slow_readings_are_refreshed_once_per_second() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::MONO).unwrap();
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    played.play(frames(1.5), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    assert_eq!(readings.momentary.get().frame().get(), 72_000);
    assert_eq!(readings.integrated.get().frame().get(), 48_000);
    assert_eq!(readings.range.get().frame().get(), 48_000);
    played.play(frames(0.5), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    assert_eq!(readings.integrated.get().frame().get(), 96_000);
}

/// Before the first second is reached the slow readings are unwritten, whatever the blocks: no
/// block writes them with a stamp that depends on its length.
#[test]
fn the_slow_readings_are_first_written_by_the_block_that_reaches_a_second() {
    for block in [1, 100, BLOCK] {
        let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::MONO).unwrap();
        let readings = controls.readings;
        let mut played = Played::new(&mut node);
        played.play(frames(1.0) - 100, block, &sine(997.0, -20.0), &[], |_| {});
        assert_eq!(
            readings.integrated.get(),
            Reading::none(),
            "blocks of {block}"
        );
        assert_eq!(readings.range.get(), Reading::none(), "blocks of {block}");
        played.play(100, block, &sine(997.0, -20.0), &[], |_| {});
        assert_eq!(readings.integrated.get().frame().get(), 48_000);
        assert_eq!(readings.range.get().frame().get(), 48_000);
    }
}

/// Table 4 of BS.1770-5: a surround channel weighs 1.41, the LFE nothing, and the map of a 5.1
/// sound system names them. A full-scale sine reads -3.01 LKFS in a front channel, `-3.01 + 10 log10
/// 1.41` = -1.52 in a surround one and has no loudness in the LFE.
#[test]
fn the_channels_of_a_5_1_map_weigh_as_the_table_says() {
    // FL FR FC LFE SL SR
    let map = ChannelMap::from(SoundSystem::Surround51);
    let loudness = |which: &'static [usize]| {
        let (mut node, controls) = LoudnessMeter::<f64>::new(map).unwrap();
        let readings = controls.readings;
        let mut played = Played::new(&mut node);
        played.play(frames(1.0), BLOCK, &sine_in(which, 997.0, 0.0), &[], |_| {});
        readings.momentary.get().value().unwrap().get()
    };
    assert!((loudness(&[0]) + 3.01).abs() <= 0.02);
    assert!((loudness(&[4]) + 1.52).abs() <= 0.02);
    assert_eq!(loudness(&[3]), f64::NEG_INFINITY);
}

/// The loudness meter reads the true peak of each channel of the unweighted signal: full-scale
/// sines at a quarter of the sample rate, their samples 45 degrees from the peaks, in FL and in the
/// LFE (which weighs nothing in the loudness) read 0 dB TP, FR at half amplitude -6.02 dB TP, and a
/// reset clears them.
#[test]
fn the_loudness_meter_reads_the_true_peak_of_each_channel() {
    // FL FR FC LFE SL SR
    let map = ChannelMap::from(SoundSystem::Surround51);
    let (mut node, controls) = LoudnessMeter::<f64>::new(map).unwrap();
    let readings = controls.readings.clone();
    let mut played = Played::new(&mut node);
    let tone = |channel: usize, frame: u64| {
        let level = [1.0, 0.5, 0.0, 1.0, 0.0, 0.0][channel];
        level * (FRAC_PI_2 * frame as f64 + FRAC_PI_4).sin()
    };
    played.play(frames(0.1), BLOCK, &tone, &[], |_| {});
    let read = |c| readings.true_peak(c).unwrap().value().unwrap().get();
    assert_eq!(readings.channels(), 6);
    assert!(read(0).abs() <= 0.1, "{}", read(0));
    assert!((read(1) + 6.02).abs() <= 0.1, "{}", read(1));
    assert_eq!(read(2), f64::NEG_INFINITY);
    assert!(read(3).abs() <= 0.1, "{}", read(3));
    assert_eq!(readings.true_peak(6), None);
    controls.reset.request();
    played.play(frames(0.1), BLOCK, &|_, _| 0.0, &[], |_| {});
    assert_eq!([read(0), read(3)], [f64::NEG_INFINITY; 2]);
}

/// A map with no speakers to weigh by is refused when the meter is built.
#[test]
fn a_discrete_map_is_refused() {
    let map = ChannelMap::Discrete(tutti_buffers::ChannelCount::STEREO);
    assert!(LoudnessMeter::<f64>::new(map).is_err());
}

/// A reset clears the windows and the integrated store: the block after it reads nothing yet, and
/// the integrated loudness is read again from nothing.
#[test]
fn a_reset_starts_the_measurement_again() {
    let (mut node, controls) = LoudnessMeter::<f64>::new(ChannelMap::MONO).unwrap();
    let readings = controls.readings.clone();
    let mut played = Played::new(&mut node);
    played.play(frames(5.0), BLOCK, &sine(997.0, -20.0), &[], |_| {});
    assert!(readings.integrated.get().value().is_some());
    controls.reset.request();
    played.block(BLOCK, &sine(997.0, -20.0), &[]);
    assert_eq!(readings.momentary.get().value(), None);
    assert_eq!(readings.integrated.get().value(), None);
    assert_eq!(
        readings.integrated.get().frame().get(),
        frames(5.0) + BLOCK as u64
    );
}
