//! The formant filter: a sine comes out at the response of five parallel band-passes at the
//! table's figures.

use crate::support::{RATE, blocks, driven, ring};
use std::f64::consts::PI;
use tutti_buffers::ChannelMap;
use tutti_graph_contract::{Instance, Source};
use tutti_nodes_contract::amplitude;
use tutti_nodes_resonator::{FormantFilter, FormantFilterControls, Voice, Vowel};
use tutti_units::Mix;

/// `(frequency, bandwidth, level in dB)` of the Csound manual's bass "a" and "o".
const BASS_A: [(f64, f64, f64); 5] = [
    (600.0, 60.0, 0.0),
    (1_040.0, 70.0, -7.0),
    (2_250.0, 110.0, -9.0),
    (2_450.0, 120.0, -9.0),
    (2_750.0, 130.0, -20.0),
];
const BASS_O: [(f64, f64, f64); 5] = [
    (400.0, 40.0, 0.0),
    (750.0, 80.0, -11.0),
    (2_400.0, 100.0, -21.0),
    (2_600.0, 120.0, -20.0),
    (2_900.0, 120.0, -40.0),
];

/// The gain at `hz` of the parallel sum of bilinear band-passes of 0 dB peak, `Q` the frequency
/// over the bandwidth, `mix` of the way from `BASS_A` to `BASS_O`.
fn response(hz: f64, mix: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (a, o) in BASS_A.iter().zip(BASS_O) {
        let line = |a: f64, b: f64| a + (b - a) * mix;
        let (f, bw, db) = (line(a.0, o.0), line(a.1, o.1), line(a.2, o.2));
        let x = (PI * hz / RATE).tan() / (PI * f / RATE).tan();
        let damped = x * bw / f;
        // j d / (1 - x^2 + j d), times the level.
        let (dr, di) = (1.0 - x * x, damped);
        let gain = 10f64.powf(db / 20.0) / (dr * dr + di * di);
        re += gain * damped * di;
        im += gain * damped * dr;
    }
    re.hypot(im)
}

fn bass() -> (FormantFilter<f64>, FormantFilterControls) {
    FormantFilter::new(ChannelMap::MONO, Voice::Bass, Vowel::A)
}

/// The level of a sine of `hz` through `instance` over its second second, past the transient.
fn level(instance: Instance<f64>, hz: f64, mix_input: f64) -> f64 {
    let script = blocks(96_000, Source::Sine(hz / RATE));
    let out = ring(instance, 1, &driven(script, 0, Source::Constant(mix_input)));
    amplitude(&out, hz / RATE, 48_000)
}

fn assert_level(got: f64, hz: f64, mix: f64) {
    let want = response(hz, mix);
    assert!(
        (got - want).abs() <= 1e-6 * want.max(0.01),
        "{hz} Hz at mix {mix}: got {got}, want {want}"
    );
}

#[test]
fn a_sine_comes_out_at_the_vowels_response() {
    for hz in [200.0, 600.0, 1_040.0, 2_450.0, 5_000.0] {
        assert_level(level(Instance::new(bass().0), hz, 0.0), hz, 0.0);
    }
}

#[test]
fn the_mix_cell_and_input_move_every_formant_toward_the_other_vowel() {
    for hz in [400.0, 600.0, 750.0] {
        for (cell, input) in [(1.0, 0.0), (0.5, 0.0), (0.25, 0.25)] {
            let (node, controls) = bass();
            controls.toward.store(Vowel::O);
            controls.mix.store(Mix::new(cell).unwrap());
            assert_level(level(Instance::new(node), hz, input), hz, cell + input);
        }
    }
}

#[test]
fn the_voice_and_vowel_cells_choose_the_table() {
    let (node, controls) = FormantFilter::<f64>::new(ChannelMap::MONO, Voice::Alto, Vowel::I);
    controls.voice.store(Voice::Bass);
    controls.vowel.store(Vowel::O);
    controls.toward.store(Vowel::O);
    assert_level(level(Instance::new(node), 750.0, 0.0), 750.0, 1.0);
}
