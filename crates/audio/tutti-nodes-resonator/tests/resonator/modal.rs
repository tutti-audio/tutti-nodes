//! The modal resonator: each mode's impulse response is a damped sine written down by hand.

use crate::support::{RATE, assert_frames, driven, impulse, ring};
use std::f64::consts::TAU;
use tutti_buffers::ChannelMap;
use tutti_nodes_contract::{Instance, Source};
use tutti_nodes_resonator::{ModalResonator, ModalResonatorControls, Mode, Modes};
use tutti_units::{Gain, Hz, Seconds};

/// `(frequency, decay, gain)` of the two modes.
const MODES: [(f64, f64, f64); 2] = [(500.0, 0.25, 1.0), (1_370.0, 0.1, 0.5)];

pub(crate) fn modes() -> Modes {
    let modes = MODES.map(|(f, t, g)| Mode::new(Hz::new(f), Seconds::new(t), Gain::new(g)));
    Modes::try_from(modes.as_slice()).unwrap()
}

fn bar_resonator() -> (ModalResonator<f64>, ModalResonatorControls) {
    ModalResonator::new(ChannelMap::MONO, modes())
}

/// The sum of `g r^k sin(wk)` over the modes, the frequencies scaled by `pitch` and the decays by
/// `ring`, `k` frames after an impulse.
fn struck(k: usize, pitch: f64, ring: f64) -> f64 {
    MODES
        .iter()
        .map(|&(f, t, g)| {
            let k = k as f64;
            let r = 10f64.powf(-3.0 / (t * ring * RATE));
            g * r.powf(k) * (TAU * f * pitch / RATE * k).sin()
        })
        .sum()
}

#[test]
fn each_mode_rings_at_its_frequency_and_falls_60_db_in_its_decay() {
    let out = ring(Instance::new(bar_resonator().0), 2, &impulse(8_192, 0));
    assert_frames(&out, 1e-9, "the two modes", |n| struck(n, 1.0, 1.0));
}

#[test]
fn the_frequency_and_decay_cells_move_every_mode_by_the_first_ones_ratio() {
    let (node, controls) = bar_resonator();
    controls.frequency.store(Hz::new(750.0));
    controls.decay.store(Seconds::new(0.5));
    // A block of 64 frames of silence first, so that the write at frame 0 has ramped in (240
    // frames) well before the strike.
    let out = ring(Instance::new(node), 2, &impulse(4_096, 512));
    assert_frames(&out[512..], 1e-9, "the moved modes", |n| {
        struck(n, 1.5, 2.0)
    });
}

#[test]
fn the_frequency_input_adds_octaves_and_the_decay_input_seconds() {
    let script = driven(impulse(4_096, 512), 0, Source::Constant(1.0));
    let script = driven(script, 1, Source::Constant(0.25));
    let out = ring(Instance::new(bar_resonator().0), 2, &script);
    assert_frames(&out[512..], 1e-9, "the driven modes", |n| {
        struck(n, 2.0, 2.0)
    });
}

#[test]
fn a_stereo_bank_strikes_each_channel_alone() {
    let node = ModalResonator::<f64>::new(ChannelMap::STEREO, modes()).0;
    let script = impulse(1_024, 0)
        .into_iter()
        .map(|step| step.with_signal(0, Source::ImpulseOn(1, 0)))
        .collect::<Vec<_>>();
    let out = ring(Instance::new(node), 2, &script);
    let left = tutti_nodes_contract::channel(&out, 64, 2, 0);
    let right = tutti_nodes_contract::channel(&out, 64, 2, 1);
    assert!(left.iter().all(|&y| y == 0.0), "the left was not struck");
    assert_frames(&right, 1e-9, "the right", |n| struck(n, 1.0, 1.0));
}
