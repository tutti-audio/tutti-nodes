//! The peak and RMS meter: the figures of a full-scale sine, the return time of the peak meter and
//! the rise time of the RMS meter, the controls and the stamp.

use crate::support::{Played, frames, sine};
use tutti_buffers::ChannelMap;
use tutti_nodes_meter::{Level, LevelMeter, PEAK_FALL_TIME, RMS_TIME};
use tutti_units::Seconds;

const BLOCK: usize = 480;

fn level_at_end(
    meter: &mut Played<f64>,
    readings: &tutti_nodes_meter::LevelReadings,
    total: u64,
    signal: &impl Fn(usize, u64) -> f64,
) -> f64 {
    meter.play(total, BLOCK, signal, &[], |_| {});
    readings.channel(0).unwrap().value().unwrap().get()
}

/// A full-scale sine reads 0 dBFS on a peak meter: at a quarter of the sample rate the samples are
/// 0, 1, 0, -1.
#[test]
fn a_full_scale_sine_peaks_at_0_dbfs() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    let quarter = |_: usize, frame: u64| [0.0, 1.0, 0.0, -1.0][(frame % 4) as usize];
    let got = level_at_end(&mut played, &readings, frames(1.0), &quarter);
    assert!(got.abs() <= 0.005, "{got} dBFS");
}

/// A full-scale sine has the mean square 1/2, so an RMS meter reads -3.01 dBFS once it has
/// integrated (the figure of BS.1770 Annex 1 without the weighting).
#[test]
fn a_full_scale_sine_reads_minus_3_01_dbfs_on_an_rms_meter() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Rms);
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    let got = level_at_end(&mut played, &readings, frames(3.0), &sine(997.0, 0.0));
    assert!((got + 3.0103).abs() <= 0.02, "{got} dBFS");
}

/// Each channel is read on its own: levels of 1, 0.5 and silence read 0 dB, -6.02 dB and `-inf`.
#[test]
fn each_channel_reads_its_own_peak() {
    let (mut node, controls) = LevelMeter::<f64>::new(
        ChannelMap::Discrete(tutti_buffers::ChannelCount::clamped(3)),
        Level::Peak,
    );
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    let levels = |channel: usize, _: u64| [1.0, 0.5, 0.0][channel];
    played.play(frames(0.5), BLOCK, &levels, &[], |_| {});
    let read = |c| readings.channel(c).unwrap().value().unwrap().get();
    assert!(read(0).abs() <= 0.01);
    assert!((read(1) + 6.02).abs() <= 0.01, "{}", read(1));
    assert_eq!(read(2), f64::NEG_INFINITY);
    assert_eq!(readings.channel(3), None);
}

/// The peak meter's default return time is 20 dB in 1.7 s (IEC 60268-18): after an impulse of full
/// scale, the level at 1.7 s is -20 dB. A block reads the highest level within it, which is the level
/// at the block's start, so the block that ends 480 frames after 1.7 s reads the level at 1.7 s.
#[test]
fn the_peak_falls_20_db_in_1_7_seconds() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    let impulse = |_: usize, frame: u64| f64::from(frame == 0);
    let mut at_1_7 = None;
    let fall = frames(1.7);
    played.play(fall + BLOCK as u64, BLOCK, &impulse, &[], |end| {
        if end == fall + BLOCK as u64 {
            at_1_7 = readings.channel(0).unwrap().value();
        }
    });
    let got = at_1_7.unwrap().get();
    assert!((got + 20.0).abs() <= 0.02, "{got} dB after 1.7 s");
    assert!((PEAK_FALL_TIME.get() * 10f64.ln() - 1.7).abs() < 1e-12);
}

/// An RMS meter's default time is the VU meter's rise (IEC 60268-17): the reading of a steady signal,
/// the level and not its square, reaches 99% in 300 ms, so a constant 1.0 reads `20 log10 0.99` =
/// -0.0873 dB at 300 ms. The mean square is then `0.99^2`, which a time constant `tau` reaches as
/// `1 - e^(-0.3 / tau)`.
#[test]
fn the_rms_reading_reaches_99_percent_in_300_ms() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Rms);
    let readings = controls.readings;
    let mut played = Played::new(&mut node);
    let one = |_: usize, _: u64| 1.0;
    let got = level_at_end(&mut played, &readings, frames(0.3), &one);
    assert!((got - 20.0 * 0.99f64.log10()).abs() <= 0.006, "{got} dB");
    let reading = (-(-0.3 / RMS_TIME.get()).exp_m1()).sqrt();
    assert!((reading - 0.99).abs() < 1e-12, "{reading}");
}

/// A time of zero reads the level at once: the peak is gone from the next block, the RMS is the
/// signal's.
#[test]
fn a_zero_time_follows_the_signal_at_once() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings.clone();
    controls.time.store(Seconds::ZERO);
    let mut played = Played::new(&mut node);
    let impulse = |_: usize, frame: u64| f64::from(frame == 3);
    played.play(BLOCK as u64, BLOCK, &impulse, &[], |_| {});
    assert!(readings.channel(0).unwrap().value().unwrap().get().abs() <= 0.01);
    played.play(BLOCK as u64, BLOCK, &impulse, &[], |_| {});
    assert_eq!(
        readings.channel(0).unwrap().value().unwrap().get(),
        f64::NEG_INFINITY
    );

    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Rms);
    let readings = controls.readings.clone();
    controls.time.store(Seconds::ZERO);
    let mut played = Played::new(&mut node);
    let half = |_: usize, _: u64| 0.5;
    played.play(BLOCK as u64, BLOCK, &half, &[], |_| {});
    let got = readings.channel(0).unwrap().value().unwrap().get();
    assert!((got + 6.02).abs() <= 0.01, "{got}");
}

/// A time input adds seconds to the cell: with the cell at 0 and the input at 0.1 s, a constant
/// 1.0 reads `10 log10 (1 - 1/e)` = -1.99 dB after 0.1 s.
#[test]
fn a_time_input_adds_seconds_to_the_cell() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Rms);
    let readings = controls.readings.clone();
    controls.time.store(Seconds::ZERO);
    let mut played = Played::new(&mut node);
    let one = |_: usize, _: u64| 1.0;
    played.play(frames(0.1), BLOCK, &one, &[0.1], |_| {});
    let got = readings.channel(0).unwrap().value().unwrap().get();
    assert!(
        (got - 10.0 * (1.0 - (-1.0f64).exp()).log10()).abs() <= 0.01,
        "{got}"
    );
}

/// A NaN sample leaves the level where it was: the reading after a block of NaN is finite.
#[test]
fn a_nan_sample_leaves_the_level_where_it_was() {
    for level in [Level::Peak, Level::Rms] {
        let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, level);
        let readings = controls.readings;
        let mut played = Played::new(&mut node);
        played.play(BLOCK as u64, BLOCK, &|_, _| 0.5, &[], |_| {});
        played.play(BLOCK as u64, BLOCK, &|_, _| f64::NAN, &[], |_| {});
        let got = readings.channel(0).unwrap().value().unwrap().get();
        assert!(got.is_finite() && got < -5.0, "{level:?}: {got}");
    }
}

/// The reading is stamped with the output frame at the end of the block: the block start plus the
/// alignment less the arrival, plus the block's length.
#[test]
fn the_reading_is_stamped_with_the_output_frame_at_the_end_of_the_block() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings;
    let mut played = Played::new(&mut node).aligned(256, 64);
    assert_eq!(
        readings.channel(0).unwrap().value(),
        None,
        "nothing is read before the first block"
    );
    played.block(100, &|_, _| 0.5, &[]);
    assert_eq!(readings.channel(0).unwrap().frame().get(), 256 - 64 + 100);
    played.block(37, &|_, _| 0.5, &[]);
    assert_eq!(
        readings.channel(0).unwrap().frame().get(),
        100 + 256 - 64 + 37
    );
    assert_eq!(played.frame(), 137);
}
