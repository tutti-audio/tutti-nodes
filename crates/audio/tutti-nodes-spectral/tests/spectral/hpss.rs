//! The separation over a window of 1024 frames and a hop of 256 for what it does to a click train
//! and a sine, and over a window of 256 and a hop of 64 for the checks every node passes.

use crate::drive::{assert_rests_into_a_new_stream, drive, energy, late};
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask as dsp;
use tutti_dsp_stft::{ColaGeometry, StftGeometry};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    Instance, Shape, Source, assert_near, assert_same_bits, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render_honouring_idle, script,
    sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_spectral::{
    FftFloat, HopSize, Hpss, HpssConfig, KernelLength, Margin, MaskRule, WindowLength,
};
use tutti_units::{Latency, SampleRate, Samples};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

/// 64 cycles in 4096 frames: 750 Hz at 48 kHz.
const PITCH: f64 = 64.0 / 4_096.0;

fn window(frames: usize) -> WindowLength {
    WindowLength::new(Samples::new(frames)).unwrap()
}

/// A hop of a quarter of the window.
fn hop(window: usize) -> HopSize {
    HopSize::new(Samples::new(window / 4)).unwrap()
}

fn separation<F: Float + FftFloat>(map: ChannelMap, frames: usize, config: HpssConfig) -> Hpss<F> {
    Hpss::new(map, window(frames), hop(frames), config).expect("a separation")
}

fn instance<F: Float + FftFloat>(map: ChannelMap) -> Instance<F> {
    Instance::new(separation::<F>(map, 256, HpssConfig::default()))
}

#[test]
fn a_sine_comes_out_harmonic_and_a_click_train_percussive() {
    // A window of 1024 and 8 hops of 256.
    const LATENCY: usize = 3_072;
    let frames = 32_768;
    let sine: Vec<f64> = (0..frames)
        .map(|n| 0.25 * Source::Sine(PITCH).sample_at(0, 0, n as u64))
        .collect();
    // A click every 4800 frames, 10 a second at 48 kHz.
    let clicks: Vec<f64> = (0..frames)
        .map(|n| f64::from(u8::from(n % 4_800 == 2_400)))
        .collect();
    let input: Vec<f64> = sine.iter().zip(&clicks).map(|(a, b)| a + b).collect();
    let out = drive(
        separation::<f64>(ChannelMap::MONO, 1_024, HpssConfig::default()),
        RenderConfig::default(),
        std::slice::from_ref(&input),
    );
    let (harmonic, percussive) = (&out[0], &out[1]);
    let (sine, clicks, input) = (
        late(&sine, LATENCY),
        late(&clicks, LATENCY),
        late(&input, LATENCY),
    );
    for n in 0..frames {
        assert_near(harmonic[n] + percussive[n], input[n], 1e-9, "the two parts");
    }
    // The stretch past the first medians.
    let from = 8_192;
    let off = |out: &[f64], want: &[f64]| {
        let residual: Vec<f64> = out.iter().zip(want).map(|(y, x)| y - x).collect();
        energy(&residual[from..])
    };
    let (of_sine, of_clicks) = (energy(&sine[from..]), energy(&clicks[from..]));
    let harmonic_error = off(harmonic, &sine) / of_sine;
    let percussive_error = off(percussive, &clicks) / of_clicks;
    // Each part is its signal: the harmonic output is the sine within -40 dB, the percussive one
    // the click train within -20 dB.
    assert!(harmonic_error < 1e-4, "{harmonic_error}");
    assert!(percussive_error < 1e-2, "{percussive_error}");
}

/// The part of `input` a dsp separation writes, fed in one call.
fn dsp_part(config: HpssConfig, part: dsp::Part, input: &[f64]) -> Vec<f64> {
    let geometry = ColaGeometry::try_from(StftGeometry::new(
        SampleRate::HZ_48000,
        window(256),
        hop(256),
    ))
    .unwrap();
    let mut hpss = dsp::Hpss::new(ChannelCount::MONO, geometry, config, part);
    let mut out = vec![0.0; input.len()];
    hpss.process(Planes::mono(input), PlanesMut::mono(&mut out))
        .unwrap();
    out
}

#[test]
fn each_output_is_the_dsps_part_to_the_bit_through_its_ring_out() {
    let config = HpssConfig::new(
        KernelLength::new(9).unwrap(),
        KernelLength::new(31).unwrap(),
        MaskRule::Binary(Margin::new(2.0).unwrap()),
    );
    let input: Vec<f64> = (0..8_192)
        .map(|n| match n {
            0..2_048 => Source::Noise(0.5).sample_at(0, 0, n),
            _ => 0.0,
        })
        .collect();
    let out = drive(
        separation::<f64>(ChannelMap::MONO, 256, config),
        RenderConfig::default(),
        std::slice::from_ref(&input),
    );
    for (port, part) in [dsp::Part::Harmonic, dsp::Part::Percussive]
        .into_iter()
        .enumerate()
    {
        let want = dsp_part(config, part, &input);
        assert!(want.iter().any(|&y| y != 0.0), "{part:?}");
        assert_same_bits(&out[port], &want, "the dsp's part");
    }
}

#[test]
fn the_declared_latency_is_the_window_and_the_medians_lookahead() {
    let mut node = separation::<f64>(ChannelMap::STEREO, 256, HpssConfig::default());
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    // 256 and 8 hops of 64.
    assert_eq!(
        declaration.latency(),
        Latency::new(Samples::new(768)).unwrap()
    );
}

#[test]
fn the_separation_reports_after_the_latency_and_the_dsps_tail() {
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(100, 64, Source::Silence, Source::Silence));
    let rendered = render_honouring_idle(
        instance::<f64>(ChannelMap::MONO),
        SHAPE,
        RenderConfig::default(),
        &steps,
    );
    // The first block that ends past the latency of 768 and the tail of 255.
    assert_eq!(100 - rendered.skipped, (768 + 255) / 64 + 1);
}

#[test]
fn honouring_a_separations_idle_reports_gives_the_same_bits() {
    let summary = idle_is_honest(
        || instance::<f32>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 200),
    );
    assert!(summary.skipped > 100, "skipped {}", summary.skipped);
}

#[test]
fn a_separation_that_rested_starts_again_as_a_new_one_whatever_the_blocks_are() {
    assert_rests_into_a_new_stream(
        || separation::<f64>(ChannelMap::MONO, 256, HpssConfig::default()),
        1,
    );
}

fn every_check<F: Float + FftFloat>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || instance::<F>(map);
    writes_every_output_sample(make, SHAPE, config);
    non_finite_input_does_not_latch(make, SHAPE, config);
    process_does_not_allocate(make, SHAPE, config);
    output_does_not_depend_on_the_cut(make, SHAPE, config);
}

#[test]
fn the_separation_passes_the_checks_at_both_widths() {
    every_check::<f32>(ChannelMap::MONO);
    every_check::<f32>(ChannelMap::STEREO);
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn a_separation_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || instance::<f64>(ChannelMap::MONO),
            SHAPE,
            RenderConfig::default(),
            first,
        );
    }
}

#[test]
fn the_two_widths_play_the_same_separation() {
    f32_agrees_with_f64(
        || instance::<f32>(ChannelMap::STEREO),
        || instance::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        1e-4,
    );
}
