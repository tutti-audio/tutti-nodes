//! The quantizer: the rounding to the format's step, the statistics of the dither's error, the
//! mean that noise shaping keeps, the seed, the count of clipped samples and idle.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{channel, played};
use tutti_nodes_distortion::{DitherShape, NoiseShaping, Quantizer};

/// The step of `i16`.
const STEP: f64 = 1.0 / 32_768.0;

const SHAPE: Shape = Shape::new(1, 0);

fn mono(dither: Option<DitherShape>, seed: u64) -> Instance<f64> {
    Instance::new(Quantizer::<f64>::new(ChannelMap::MONO, dither, seed).0)
}

/// `blocks` blocks of 480 frames of the constant `value`.
fn constant(blocks: usize, value: f64) -> Vec<InputBlock> {
    vec![InputBlock::new(480, Source::Constant(value), Source::Silence); blocks]
}

#[test]
fn without_dither_each_sample_is_the_nearest_step_and_halves_go_to_even() {
    for (input, steps) in [
        (100.25, 100.0),
        (100.5, 100.0),
        (101.5, 102.0),
        (-100.75, -101.0),
    ] {
        let out = played(mono(None, 0), SHAPE, &constant(1, input * STEP));
        assert!(
            out.iter().all(|&y| y == steps * STEP),
            "{input} steps gave {} steps",
            out[0] / STEP
        );
    }
}

/// The mean and the mean square of the error, in steps, of a constant 100.25 steps over 2^18
/// samples.
fn error_moments(dither: DitherShape) -> (f64, f64) {
    let input = 100.25 * STEP;
    let out = played(mono(Some(dither), 7), SHAPE, &constant(547, input));
    let errors: Vec<f64> = out.iter().map(|&y| (y - input) / STEP).collect();
    let mean = errors.iter().sum::<f64>() / errors.len() as f64;
    let square = errors.iter().map(|e| e * e).sum::<f64>() / errors.len() as f64;
    (mean, square)
}

#[test]
fn triangular_dither_gives_an_error_of_no_mean_and_a_power_of_a_quarter_of_a_step_squared() {
    // Zölzer: the total error of TPDF dither has a mean of 0 and a variance of Δ²/4 for any input.
    for dither in [DitherShape::Triangular, DitherShape::HighPassTriangular] {
        let (mean, square) = error_moments(dither);
        assert!(mean.abs() < 0.005, "{dither:?}: mean {mean} steps");
        assert!(
            (square - 0.25).abs() < 0.005,
            "{dither:?}: power {square} steps²"
        );
    }
}

#[test]
fn rectangular_dither_gives_an_error_of_no_mean_and_a_power_that_follows_the_input() {
    // RPDF: a quarter of the way between two steps the error is -1/4 three times in four and 3/4
    // once, a mean of 0 and a power of 3/16.
    let (mean, square) = error_moments(DitherShape::Rectangular);
    assert!(mean.abs() < 0.005, "mean {mean} steps");
    assert!((square - 0.1875).abs() < 0.005, "power {square} steps²");
}

#[test]
fn first_order_noise_shaping_keeps_the_mean_that_rounding_alone_loses() {
    // With the error fed back through 1 - z^-1 the errors of n frames sum to the last error alone.
    let input = 100.25 * STEP;
    let shaping = NoiseShaping::from_taps(&[-1.0]).unwrap();
    let node = Quantizer::<f64>::new(ChannelMap::MONO, None, 0)
        .0
        .with_noise_shaping(shaping);
    let out = played(Instance::new(node), SHAPE, &constant(10, input));
    let mean = out.iter().sum::<f64>() / out.len() as f64;
    assert!(
        (mean - input).abs() <= STEP / out.len() as f64,
        "mean {} steps",
        mean / STEP
    );
}

#[test]
fn the_seed_decides_the_noise() {
    let play = |seed| {
        played(
            mono(Some(DitherShape::Triangular), seed),
            SHAPE,
            &constant(4, 0.25 * STEP),
        )
    };
    assert_eq!(play(3), play(3));
    assert_ne!(play(3), play(4));
}

#[test]
fn the_two_channels_get_noise_of_their_own() {
    let (node, _) = Quantizer::<f64>::new(ChannelMap::STEREO, Some(DitherShape::Triangular), 3);
    let out = played(Instance::new(node), SHAPE, &constant(4, 0.25 * STEP));
    assert_ne!(channel(&out, 480, 2, 0), channel(&out, 480, 2, 1));
}

#[test]
fn a_sample_over_the_range_comes_out_at_the_top_step_and_is_counted() {
    let (node, readings) = Quantizer::<f64>::new(ChannelMap::STEREO, None, 0);
    let out = played(Instance::new(node), SHAPE, &constant(2, 2.0));
    assert!(out.iter().all(|&y| y == 1.0 - STEP), "{:?}", &out[..2]);
    assert_eq!(readings.clipped.get().get(), 2 * 2 * 480);
}

#[test]
fn a_quantizer_of_no_noise_reports_idle_at_once_and_one_with_noise_never() {
    let mut script = vec![InputBlock::new(64, Source::Noise(0.5), Source::Silence); 2];
    script.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        20
    ]);
    let skipped =
        |instance| render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script).skipped;
    assert_eq!(skipped(mono(None, 0)), 19);
    assert_eq!(skipped(mono(Some(DitherShape::Rectangular), 0)), 0);
    let shaped = Quantizer::<f64>::new(ChannelMap::MONO, None, 0)
        .0
        .with_noise_shaping(NoiseShaping::from_taps(&[-1.0]).unwrap());
    assert_eq!(skipped(Instance::new(shaped)), 0);
}

#[test]
fn honouring_the_idle_reports_of_a_quantizer_of_no_noise_gives_the_same_bits() {
    let mut script = vec![InputBlock::new(64, Source::Noise(0.5), Source::Silence); 2];
    script.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        20
    ]);
    script.extend(vec![
        InputBlock::new(64, Source::Noise(0.5), Source::Silence);
        2
    ]);
    let summary = idle_is_honest(
        || Instance::new(Quantizer::<f32>::new(ChannelMap::STEREO, None, 0).0),
        SHAPE,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(summary.skipped > 10, "{} blocks skipped", summary.skipped);
}

fn every_check<F: Float>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || {
        let (node, _) = Quantizer::<F>::new(map, Some(DitherShape::Triangular), 9);
        Instance::new(node.with_noise_shaping(NoiseShaping::from_taps(&[-1.0]).unwrap()))
    };
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_quantizer_passes_the_checks() {
    every_check::<f32>(ChannelMap::MONO);
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_two_widths_of_a_quantizer_agree_to_a_step() {
    // The dither drawn in f32 and in f64 rounds a value on a boundary either way.
    let (shape, seed) = (DitherShape::Triangular, 5);
    f32_agrees_with_f64(
        || Instance::new(Quantizer::<f32>::new(ChannelMap::MONO, Some(shape), seed).0),
        || Instance::new(Quantizer::<f64>::new(ChannelMap::MONO, Some(shape), seed).0),
        SHAPE,
        RenderConfig::default(),
        None,
        STEP,
    )
    .unwrap();
}

#[test]
fn each_channel_is_quantized_from_its_own_input() {
    let (node, _) = Quantizer::<f64>::new(ChannelMap::STEREO, None, 0);
    let levels = Source::Levels([100.25 * STEP, -3.75 * STEP, 0.0, 0.0]);
    let step = InputBlock::new(480, levels, Source::Silence);
    let out = played(Instance::new(node), SHAPE, &[step]);
    assert!(channel(&out, 480, 2, 0).iter().all(|&y| y == 100.0 * STEP));
    assert!(channel(&out, 480, 2, 1).iter().all(|&y| y == -4.0 * STEP));
}
