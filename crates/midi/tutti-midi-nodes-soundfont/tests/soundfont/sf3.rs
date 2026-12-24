//! A version 3 bank, its sample decoded from Ogg Vorbis when the bank is made.
//!
//! `tests/data/mono.ogg` is 200 samples of a 400 Hz sine of amplitude 1/8 sampled at 8000 Hz,
//! encoded by ffmpeg's `libvorbis`.

use tutti_soundfont_file_testing::{Sample, version};

use crate::support::{file, load, node, on, preset, streams, zone};

const MONO: &[u8] = include_bytes!("../data/mono.ogg");

#[test]
fn a_compressed_bank_sounds_its_decoded_sample() {
    // One compressed sample, looped over its 8 whole cycles from the second.
    let mut bank = file(vec![preset(0, 0, 0)], vec![vec![zone((0, 127), 0, &[])]]);
    let mut header = Sample::compressed(0, MONO.len());
    header.points[2] = 20;
    header.points[3] = 180;
    header.rate = 8_000;
    bank.samples = vec![header];
    bank.smpl = Some(MONO.to_vec());
    bank.info[0].1 = version(3, 1);
    let bank = load(&bank);
    assert!(bank.unusable_samples().is_empty());

    let [left, ..] = streams(node(bank), [on(0, 60, 127)], 200);
    let steady = &left[2_400..];
    let rises = steady
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    let heard = rises as f64 * 48_000.0 / steady.len() as f64;
    assert!((heard - 400.0).abs() < 6.0, "{heard} Hz");
    let peak = steady.iter().fold(0.0_f64, |most, y| most.max(y.abs()));
    assert!(peak > 0.02, "{peak}");
}
