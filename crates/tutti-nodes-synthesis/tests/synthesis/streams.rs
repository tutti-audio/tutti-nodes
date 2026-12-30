//! What each node plays, worked out from its figures.

use crate::support::{PARTIALS, RATE, additive, fm, fof, grains, pair, play, quiet, shape, vosim};
use std::f64::consts::{PI, TAU};
use tutti_graph_contract::Instance;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{assert_near, tone};
use tutti_nodes_synthesis::Fm;
use tutti_units::{Hz, ModulationIndex, Normalized};

/// The level at `hz` of the second second of `out`, whose length is a whole number of cycles of
/// every multiple of 1 kHz.
fn level(out: &[f64], hz: f64) -> f64 {
    tone(out, hz / RATE, 4_800, 4_800).0
}

#[test]
fn an_fm_pair_has_sidebands_at_the_bessel_figures_of_its_index() {
    // A carrier at 5 kHz modulated at 1 kHz with an index of 1: J0 at the carrier, Jk at 5 kHz
    // plus and minus k kHz.
    const BESSEL: [f64; 4] = [
        0.765_197_686_6,
        0.440_050_585_7,
        0.114_903_484_9,
        0.019_563_354_0,
    ];
    let (node, controls) = fm::<f64>();
    controls.index.store(ModulationIndex::clamped(1.0));
    let out = play(Instance::new(node), 4, &quiet(9_600));
    for (k, want) in BESSEL.into_iter().enumerate() {
        for hz in [5_000.0 - 1_000.0 * k as f64, 5_000.0 + 1_000.0 * k as f64] {
            assert_near(level(&out, hz), want, 1e-3, &format!("{hz} Hz"));
        }
    }
    assert_near(level(&out, 4_500.0), 0.0, 1e-3, "between the sidebands");
}

#[test]
fn an_fm_voice_is_as_late_as_the_latency_it_declares() {
    // One period of 750 Hz is 64 frames.
    let patch = pair(1.0, 1.0);
    let node = || Fm::<f64>::new(patch, Hz::new(750.0)).0;
    let (declaration, _) = prepare_alone(&mut node(), &RenderConfig::default()).unwrap();
    let latency = declaration.latency().get().get() as f64;
    let out = play(Instance::new(node()), shape(4).controls, &quiet(9_600));
    let (_, phase) = tone(&out, 750.0 / RATE, 4_800, 4_800);
    let late = (-phase).rem_euclid(TAU) / TAU * 64.0;
    assert!(latency >= 1.0, "no latency declared");
    assert!(
        late <= latency + 1e-6 && late > latency - 1.0,
        "late by {late} frames, declared {latency}"
    );
}

#[test]
fn an_additive_bank_is_the_sum_of_its_partials_below_nyquist() {
    let out = play(Instance::new(additive::<f64>().0), 2, &quiet(4_800));
    for (n, y) in out.into_iter().enumerate() {
        let want: f64 = PARTIALS[..2]
            .iter()
            .map(|&(ratio, a)| a * (TAU * ratio * 1_000.0 * n as f64 / RATE).sin())
            .sum();
        assert_near(y, want, 1e-6, &format!("frame {n}"));
    }
}

#[test]
fn vosim_is_a_train_of_squared_sine_pulses_each_a_share_of_the_one_before() {
    let (node, controls) = vosim::<f64>();
    controls.decay.store(Normalized::new(0.5).unwrap());
    let out = play(Instance::new(node), 4, &quiet(1_024));
    for (n, y) in out.into_iter().enumerate() {
        let (pulse, within) = (n % 100 / 10, (n % 10) as f64);
        let want = if pulse < 3 {
            0.5f64.powi(pulse as i32) * (PI * within / 10.0).sin().powi(2)
        } else {
            0.0
        };
        assert_near(y, want, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn fof_is_a_damped_sine_started_each_period_and_summed() {
    let out = play(Instance::new(fof::<f64>(8).0), 6, &quiet(1_024));
    // Rising over 24 frames as a raised cosine, falling as e^(-pi 80 t), at 3 kHz.
    let grain = |n: f64| {
        let onset = if n < 24.0 {
            0.5 * (1.0 - (PI * n / 24.0).cos())
        } else {
            1.0
        };
        onset * (-PI * 80.0 * n / RATE).exp() * (TAU * 3_000.0 * n / RATE).sin()
    };
    for (n, y) in out.into_iter().enumerate() {
        let want: f64 = (0..=n / 100)
            .map(|k| n - 100 * k)
            .filter(|&age| age < 240)
            .map(|age| grain(age as f64))
            .sum();
        assert_near(y, want, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn fof_counts_the_grains_it_has_no_room_for() {
    // One grain of 240 frames at a time, one asked for every 100: of the onsets at 0, 100, up to
    // 900, those at 0, 300, 600 and 900 find room.
    let (node, controls) = fof::<f64>(1);
    let _ = play(Instance::new(node), 6, &quiet(1_000));
    assert_eq!(controls.readings.losses.get().refused, 6);
}

#[test]
fn a_grain_is_the_recording_at_its_position_and_pitch_under_a_hann_window() {
    // Frame 25 is the middle of a grain of 50 frames, where the window is 1.
    let middle = |position: f64, cents: f64| {
        let (node, controls) = grains::<f64>(50, 4);
        controls.position.store(Normalized::new(position).unwrap());
        controls.pitch.store(tutti_units::Cents::new(cents));
        play(Instance::new(node), 6, &quiet(1_024))
    };
    let out = middle(0.5, 0.0);
    assert_near(out[0], 0.0, 1e-9, "the window's start");
    assert_near(out[25], 0.525, 2e-3, "the middle");
    assert_near(
        out[12],
        0.512 * (PI * 12.0 / 50.0).sin().powi(2),
        2e-3,
        "a quarter",
    );
    assert!(out[50..100].iter().all(|&y| y == 0.0), "between grains");
    assert_near(out[125], out[25], 1e-9, "the next grain");
    assert_near(middle(0.2, 0.0)[25], 0.225, 2e-3, "an earlier position");
    assert_near(middle(0.5, 1_200.0)[25], 0.55, 2e-3, "an octave up");
}

#[test]
fn a_granular_player_counts_the_grains_it_has_no_room_for() {
    // One grain of 200 frames at a time, one asked for every 100.
    let (node, controls) = grains::<f64>(200, 1);
    let _ = play(Instance::new(node), 6, &quiet(1_000));
    assert_eq!(controls.readings.losses.get().refused, 5);
}
