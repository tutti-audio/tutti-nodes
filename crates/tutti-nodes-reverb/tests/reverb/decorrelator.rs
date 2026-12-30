//! The decorrelator: the energy of each channel's filter, the correlation between channels, the
//! sequence's length, the checks every node passes and idle.

use crate::support::{BLOCK, channel, correlation, first_nonzero, played};
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_reverb::{VelvetDensity, VelvetLength};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_reverb::Decorrelator;
use tutti_units::{Hz, SampleRate, Samples, Seconds};

/// One signal input and no control input.
const SHAPE: Shape = Shape::new(1, 0);

fn decorrelator<F: Float>(map: ChannelMap, seed: u64) -> Decorrelator<F> {
    Decorrelator::new(map, VelvetDensity::DEFAULT, VelvetLength::DEFAULT, seed)
}

/// The impulse response of each channel of `map` to an impulse on every channel at frame 0.
fn responses(map: ChannelMap, seed: u64, frames: usize) -> Vec<Vec<f64>> {
    let steps =
        vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence); frames.div_ceil(BLOCK)];
    let out = played(Instance::new(decorrelator::<f64>(map, seed)), SHAPE, &steps);
    let channels = map.channels().count();
    (0..channels)
        .map(|c| {
            let mut one = channel(&out, BLOCK, channels, c);
            one.truncate(frames);
            one
        })
        .collect()
}

#[test]
fn the_ports_are_the_signal_then_the_output_of_the_same_map() {
    let mut node = decorrelator::<f32>(ChannelMap::STEREO, 1);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::STEREO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn each_channels_filter_has_an_energy_of_exactly_one() {
    // The taps are scaled so that white noise keeps its power: the sum of the squares of a filter's
    // taps, which an impulse response shows, is 1.
    for seed in [1, 2, 3] {
        for response in responses(ChannelMap::STEREO, seed, 4_800) {
            let energy: f64 = response.iter().map(|y| y * y).sum();
            assert!((energy - 1.0).abs() < 1e-12, "seed {seed}: energy {energy}");
        }
    }
}

#[test]
fn the_filter_is_no_longer_than_its_length() {
    // 50 ms at 48 kHz is 2400 frames: every tap is inside it, and the filter is sparse.
    let response = &responses(ChannelMap::MONO, 7, 4_800)[0];
    let last = response.iter().rposition(|&y| y != 0.0).unwrap();
    assert!(last < 2_400, "the last pulse is at {last}");
    let pulses = response.iter().filter(|&&y| y != 0.0).count();
    assert_eq!(pulses, 100, "2000 a second over 50 ms is 100 pulses");
}

#[test]
fn the_channels_of_a_stereo_decorrelator_are_nearly_uncorrelated() {
    // Two sparse sequences of 100 pulses meet on a frame about 4 times; the correlation of their
    // outputs to white noise, the inner product of the filters, is under 0.2.
    for seed in 0..8 {
        let r = responses(ChannelMap::STEREO, seed, 4_800);
        let rho = correlation(&r[0], &r[1]);
        assert!(rho.abs() < 0.2, "seed {seed}: correlation {rho}");
    }
}

#[test]
fn a_density_above_the_rate_is_refused_when_the_node_is_prepared() {
    let mut node = Decorrelator::<f32>::new(
        ChannelMap::MONO,
        VelvetDensity::new(Hz::new(10_000.0)).unwrap(),
        VelvetLength::new(Seconds::new(0.05)).unwrap(),
        1,
    );
    let config = RenderConfig::new(
        SampleRate::new(8_000.0).unwrap(),
        MaxBlock::new(Samples::new(64)).unwrap(),
        RenderMode::Realtime,
    );
    assert!(prepare_alone(&mut node, &config).is_err());
}

fn every_check<F: Float>(map: ChannelMap) {
    // The first pulse may sit at any frame of the sequence, and no control input exists, so neither the
    // latency check nor the check of a silent control input is one of them.
    let config = RenderConfig::default();
    let make = || Instance::new(decorrelator::<F>(map, 3));
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_decorrelator_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_decorrelator_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_decorrelator_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_decorrelator_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_decorrelator_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        let make = || Instance::new(decorrelator::<f32>(ChannelMap::MONO, 3));
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    }
}

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        || Instance::new(decorrelator::<f32>(ChannelMap::STEREO, 3)),
        || Instance::new(decorrelator::<f64>(ChannelMap::STEREO, 3)),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-5,
    )
    .unwrap();
}

/// An impulse at the first frame, then `silent` blocks of silence.
fn ring_script(silent: usize) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    script
}

#[test]
fn the_output_is_the_filters_until_the_ring_out_is_over_and_exact_zero_after_it() {
    let silent = 80;
    let rendered = render_honouring_idle(
        Instance::new(decorrelator::<f64>(ChannelMap::MONO, 5)),
        SHAPE,
        RenderConfig::default(),
        &ring_script(silent),
    );
    assert!(
        rendered.skipped > 0 && rendered.skipped < silent,
        "{} blocks skipped",
        rendered.skipped
    );
    let heard: Vec<f64> = rendered.blocks.iter().flatten().copied().collect();
    let first_skipped = heard.len() - rendered.skipped * BLOCK;
    assert!(heard[first_skipped..].iter().all(|y| y.to_bits() == 0));
    assert!(first_nonzero(&heard).is_some());
}

#[test]
fn a_decorrelator_never_reports_idle_while_its_input_has_sound() {
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 200];
    let rendered = render_honouring_idle(
        Instance::new(decorrelator::<f64>(ChannelMap::MONO, 5)),
        SHAPE,
        RenderConfig::default(),
        &all_loud,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(80));
    steps.extend(sound(3));
    steps.extend(silence(80));
    for map in [ChannelMap::STEREO, ChannelMap::MONO] {
        let summary = idle_is_honest(
            || Instance::new(decorrelator::<f32>(map, 5)),
            SHAPE,
            RenderConfig::default(),
            &steps,
        )
        .unwrap();
        assert!(
            summary.skipped > 50,
            "skipped in {} blocks",
            summary.skipped
        );
    }
}
