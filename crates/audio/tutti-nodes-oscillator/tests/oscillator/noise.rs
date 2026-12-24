//! The noise node: the seed, the level and the slope of each colour's spectrum.

use crate::support::{play_shaped, play_unwired};
use tutti_buffers::ChannelMap;
use tutti_dsp_fixtures::{moments, welch};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Shape, Source, bits};
use tutti_nodes_oscillator::{Noise, NoiseColour};
use tutti_units::Amplitude;

const SHAPE: Shape = Shape {
    signals: 0,
    controls: 1,
};

/// The frames the spectra are estimated over: 2^20, a little under 22 seconds at 48 kHz.
const FRAMES: usize = 1 << 20;
/// The segments of the estimate: 8192 frames, a bin of 5.86 Hz, 255 of them half overlapping.
const SEGMENT: usize = 8_192;
const BIN_HZ: f64 = 48_000.0 / SEGMENT as f64;

fn noise(colour: NoiseColour, seed: u64, amplitude: f64) -> Noise<f64> {
    Noise::new(colour, seed, Amplitude::new(amplitude).unwrap()).0
}

/// The mean power per bin of the estimate over `low..high` hertz.
fn band(psd: &[f64], low: f64, high: f64) -> f64 {
    let bins = &psd[(low / BIN_HZ).round() as usize..(high / BIN_HZ).round() as usize];
    bins.iter().sum::<f64>() / bins.len() as f64
}

fn to_decibels(ratio: f64) -> f64 {
    10.0 * ratio.log10()
}

/// The change in decibels of the power per hertz from each octave band starting at `edges[i]` to
/// the next one, for the stream of `colour` at amplitude 1.
fn octave_steps(colour: NoiseColour, edges: &[f64]) -> Vec<f64> {
    let out = play_unwired(noise(colour, 1, 1.0), SHAPE, FRAMES);
    let psd = welch(&out, SEGMENT, SEGMENT / 2);
    let bands: Vec<f64> = edges.windows(2).map(|e| band(&psd, e[0], e[1])).collect();
    bands.windows(2).map(|b| to_decibels(b[1] / b[0])).collect()
}

/// The 3.01 dB of a halving of the power.
const HALF: f64 = 3.0103;

#[test]
fn the_same_seed_gives_the_same_stream_and_another_seed_another() {
    for colour in [NoiseColour::White, NoiseColour::Pink, NoiseColour::Brown] {
        let a = play_unwired(noise(colour, 7, 0.5), SHAPE, 4_096);
        let b = play_unwired(noise(colour, 7, 0.5), SHAPE, 4_096);
        let c = play_unwired(noise(colour, 8, 0.5), SHAPE, 4_096);
        assert_eq!(bits(&a), bits(&b), "{colour:?}");
        assert_ne!(bits(&a), bits(&c), "{colour:?}");
    }
}

#[test]
fn white_noise_of_amplitude_a_has_a_variance_of_a_squared_over_three_and_a_flat_spectrum_at_it() {
    let amplitude = 0.5;
    let out = play_unwired(noise(NoiseColour::White, 1, amplitude), SHAPE, FRAMES);
    let (mean, variance) = moments(&out);
    let want = amplitude * amplitude / 3.0;
    assert!(mean.abs() < 2e-3, "the mean is {mean}");
    assert!(
        (to_decibels(variance / want)).abs() < 0.05,
        "the variance is {variance}, want {want}"
    );
    assert!(out.iter().all(|y| y.abs() < amplitude));
    // The power per bin of white noise is its variance, in every octave.
    let psd = welch(&out, SEGMENT, SEGMENT / 2);
    for (low, high) in [
        (100.0, 200.0),
        (400.0, 800.0),
        (1_600.0, 3_200.0),
        (6_400.0, 12_800.0),
    ] {
        let level = to_decibels(band(&psd, low, high) / want);
        assert!(
            level.abs() < 0.15,
            "{low} to {high} Hz: {level} dB off the variance"
        );
    }
}

#[test]
fn pink_noise_falls_3_01_db_an_octave_within_half_a_decibel() {
    let steps = octave_steps(NoiseColour::Pink, &[94.0, 188.0, 375.0, 750.0, 1_500.0]);
    for (octave, step) in steps.iter().enumerate() {
        assert!(
            (step + HALF).abs() < 0.5,
            "octave {octave} to the next: {step} dB, want {}",
            -HALF
        );
    }
}

#[test]
fn brown_noise_falls_6_02_db_an_octave_within_half_a_decibel_above_its_corner() {
    let steps = octave_steps(
        NoiseColour::Brown,
        &[94.0, 188.0, 375.0, 750.0, 1_500.0, 3_000.0, 6_000.0],
    );
    for (octave, step) in steps.iter().enumerate() {
        assert!(
            (step + 2.0 * HALF).abs() < 0.5,
            "octave {octave} to the next: {step} dB, want {}",
            -2.0 * HALF
        );
    }
}

#[test]
fn brown_noise_stays_within_the_leaky_integrators_bound() {
    // `|y| < 0.02 / 2^-9 = 10.24` for a white input in `[-1, 1)`.
    let out = play_unwired(noise(NoiseColour::Brown, 1, 1.0), SHAPE, FRAMES);
    assert!(out.iter().all(|y| y.abs() < 10.24));
}

#[test]
fn an_amplitude_input_of_plus_20_db_multiplies_the_variance_by_one_hundred() {
    let out = play_shaped(
        noise(NoiseColour::White, 1, 0.1),
        SHAPE,
        512,
        512,
        &[Source::Constant(20.0)],
    );
    let (_, variance) = moments(&out);
    let want = 1.0 / 3.0;
    assert!(
        to_decibels(variance / want).abs() < 0.1,
        "the variance is {variance}, want {want}"
    );
}

#[test]
fn the_ports_of_a_noise_node_are_the_amplitude_input_then_the_output() {
    let mut node = noise(NoiseColour::Pink, 1, 0.5);
    let (declaration, _) = prepare_alone::<f64>(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::MONO]);
    assert!(declaration.audio_in_places().is_empty());
}
