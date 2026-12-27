//! The hard-synced oscillators: the naive wave away from the jumps, which restarts with the
//! master, and the two frequency control inputs.

use crate::support::{RATE, play_shaped, play_unwired, table};
use tutti_nodes_contract::{Shape, Source, assert_near};
use tutti_nodes_oscillator::{MinBlepWave, OscillatorWave, SyncedOscillator};
use tutti_units::{Amplitude, Hz};

const SHAPE: Shape = Shape {
    signals: 0,
    controls: 3,
};

/// The master's period and the slave's, in frames: the slave runs two and a half cycles in each
/// period of the master.
const MASTER: f64 = 480.0;
const SLAVE: f64 = 192.0;

/// The frames of a master period that are far from every jump: the slave wraps at 192 and 384 and
/// the master resets at 480, and the table corrects the 40 frames after each.
const FAR: [usize; 4] = [100, 150, 300, 460];

/// The naive saw of amplitude 0.5 at frame `n` of the output: the slave's phase since the last reset
/// of a master of `master` frames, with a slave of `slave` frames.
fn saw(n: usize, master: f64, slave: f64) -> f64 {
    let since = n as f64 % master;
    0.5 * (2.0 * (since / slave).fract() - 1.0)
}

fn polyblep(wave: OscillatorWave) -> SyncedOscillator<f64> {
    SyncedOscillator::new(
        wave,
        Hz::new(RATE / MASTER),
        Hz::new(RATE / SLAVE),
        Amplitude::new(0.5).unwrap(),
    )
    .0
}

fn minblep() -> SyncedOscillator<f64> {
    SyncedOscillator::with_min_blep(
        MinBlepWave::Saw,
        table(),
        Hz::new(RATE / MASTER),
        Hz::new(RATE / SLAVE),
        Amplitude::new(0.5).unwrap(),
    )
    .0
}

fn assert_saw(out: &[f64], periods: std::ops::Range<usize>, master: f64, slave: f64, what: &str) {
    for period in periods {
        for frame in FAR {
            let n = period * master as usize + frame * master as usize / MASTER as usize;
            assert_near(out[n], saw(n, master, slave), 1e-6, what);
        }
    }
}

#[test]
fn a_synced_saw_restarts_with_the_master_and_climbs_at_the_slaves_rate() {
    let out = play_unwired(polyblep(OscillatorWave::Saw), SHAPE, 1_920);
    assert_saw(&out, 0..4, MASTER, SLAVE, "saw");
}

#[test]
fn a_minblep_synced_saw_is_the_naive_synced_saw_away_from_its_jumps() {
    let out = play_unwired(minblep(), SHAPE, 1_920);
    assert_saw(&out, 0..4, MASTER, SLAVE, "minblep saw");
}

#[test]
fn a_master_input_of_plus_one_octave_halves_the_period_of_the_sync() {
    let controls = [Source::Constant(1.0)];
    for (what, out) in [
        (
            "polyblep",
            play_shaped(polyblep(OscillatorWave::Saw), SHAPE, 4, 480, &controls),
        ),
        ("minblep", play_shaped(minblep(), SHAPE, 4, 480, &controls)),
    ] {
        // A period of 240 frames, the slave wrapping at 192: these frames are in its second
        // period, where a period of 480 would still be in its first.
        for n in [340, 390, 476] {
            assert_near(out[480 + n], saw(n, 240.0, SLAVE), 1e-6, what);
        }
    }
}

#[test]
fn a_slave_input_of_plus_one_octave_doubles_the_slaves_rate_and_keeps_the_period() {
    let controls = [Source::Silence, Source::Constant(1.0)];
    for (what, out) in [
        (
            "polyblep",
            play_shaped(polyblep(OscillatorWave::Saw), SHAPE, 4, 480, &controls),
        ),
        ("minblep", play_shaped(minblep(), SHAPE, 4, 480, &controls)),
    ] {
        for n in [60, 150, 330] {
            assert_near(out[480 + n], saw(n, MASTER, SLAVE / 2.0), 1e-6, what);
        }
    }
}
