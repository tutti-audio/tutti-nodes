//! The readings at a frame do not depend on where the blocks were cut.

use crate::support::Played;
use tutti_buffers::ChannelMap;
use tutti_nodes_meter::{Level, LevelMeter, LoudnessMeter, StereoMeter};
use tutti_units::Seconds;

/// 14 400 frames: a whole number of blocks of every length below, and of stretches of 16.
const TOTAL: u64 = 14_400;
const CUTS: [usize; 5] = [1, 5, 16, 100, 480];

fn noise(channel: usize, frame: u64) -> f64 {
    let x = (frame.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((channel as u64) << 40)) >> 11;
    (x as f64 / (1u64 << 53) as f64) - 0.5
}

/// The RMS level at the end of the stream is the same bits whatever the blocks, with the time
/// moved by a control input so the grid is read.
#[test]
fn the_rms_reading_is_the_same_bits_at_every_cut() {
    let readings: Vec<u64> = CUTS
        .iter()
        .map(|&cut| {
            let (mut node, _, readings) = LevelMeter::<f64>::new(ChannelMap::STEREO, Level::Rms);
            let mut played = Played::new(&mut node);
            played.play(TOTAL, cut, &noise, &[0.02], |_| {});
            (0..2)
                .map(|c| {
                    readings
                        .channel(c)
                        .unwrap()
                        .value()
                        .unwrap()
                        .get()
                        .to_bits()
                })
                .fold(0, |a, b| a ^ b.rotate_left(7))
        })
        .collect();
    assert!(readings.windows(2).all(|w| w[0] == w[1]), "{readings:x?}");
}

/// The stereo readings are the same at every cut.
#[test]
fn the_stereo_readings_are_the_same_at_every_cut() {
    let readings: Vec<[u64; 4]> = CUTS
        .iter()
        .map(|&cut| {
            let (mut node, _, readings) = StereoMeter::<f64>::new();
            let mut played = Played::new(&mut node);
            played.play(TOTAL, cut, &noise, &[0.02], |_| {});
            [
                readings.correlation.get().value().unwrap().get().to_bits(),
                readings.balance.get().value().unwrap().get().to_bits(),
                readings.mid.get().value().unwrap().get().to_bits(),
                readings.side.get().value().unwrap().get().to_bits(),
            ]
        })
        .collect();
    assert!(readings.windows(2).all(|w| w[0] == w[1]), "{readings:x?}");
}

/// The momentary loudness at the end of the stream is the same at every cut.
#[test]
fn the_momentary_loudness_is_the_same_at_every_cut() {
    let readings: Vec<u64> = CUTS
        .iter()
        .map(|&cut| {
            let (mut node, _, readings) =
                LoudnessMeter::<f64>::new(ChannelMap::STEREO, Seconds::new(60.0)).unwrap();
            let mut played = Played::new(&mut node);
            played.play(TOTAL * 2, cut, &noise, &[], |_| {});
            readings.momentary.get().value().unwrap().get().to_bits()
        })
        .collect();
    assert!(readings.windows(2).all(|w| w[0] == w[1]), "{readings:x?}");
}

/// The two float widths read the same levels, to within the 0.01 dB step of a reading and a step
/// of rounding.
#[test]
fn the_two_widths_read_the_same_levels() {
    let both = |map: ChannelMap| {
        let (mut narrow, _, narrow_readings) = LevelMeter::<f32>::new(map, Level::Rms);
        let (mut wide, _, wide_readings) = LevelMeter::<f64>::new(map, Level::Rms);
        Played::new(&mut narrow).play(TOTAL, 480, &noise, &[], |_| {});
        Played::new(&mut wide).play(TOTAL, 480, &noise, &[], |_| {});
        (narrow_readings, wide_readings)
    };
    let (narrow, wide) = both(ChannelMap::STEREO);
    for c in 0..2 {
        let (a, b) = (narrow.channel(c).unwrap(), wide.channel(c).unwrap());
        assert_eq!(a.frame(), b.frame());
        let (a, b) = (a.value().unwrap().get(), b.value().unwrap().get());
        assert!((a - b).abs() <= 0.02, "channel {c}: {a} against {b}");
    }
}
