//! The auto-pan: the equal-power gains at stated positions, the controls and their ranges, and the
//! checks every node passes.

use crate::support::{
    channel, near, played, played_unwired, same_after, same_bits, script, through_runner,
};
use std::f64::consts::FRAC_1_SQRT_2;
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{Node, RenderConfig, RenderMode};
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_cell, sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_modulator::{AutoPan, AutoPanControls, LfoWave};
use tutti_units::{Bipolar, Hz, SampleRate, Samples};

/// One stereo signal input and the rate and depth control inputs.
const SHAPE: Shape = Shape {
    signals: 1,
    controls: 2,
};

/// The period of the figures below: 100 Hz at 48 kHz is 480 frames, the wave at its crest at frame
/// 120 and at its trough at frame 360.
const RATE_HZ: f64 = 100.0;

fn depth(value: f64) -> Bipolar {
    Bipolar::new(value).unwrap()
}

/// A sine auto-pan at `rate` and `depth`, and its cells.
fn pan<F: Float>(rate: f64, depth_value: f64) -> (AutoPan<F>, AutoPanControls) {
    AutoPan::new(LfoWave::Sine, Hz::new(rate), depth(depth_value))
}

/// The left and the right gain of a pan at `depth` and 100 Hz over a constant 1 in both channels,
/// over one cycle.
fn gains(depth_value: f64) -> (Vec<f64>, Vec<f64>) {
    let (node, _) = pan::<f64>(RATE_HZ, depth_value);
    let out = played_unwired(
        node,
        SHAPE,
        &script(1, 480, Source::Constant(1.0), Source::Silence),
    );
    (channel(&out, 480, 2, 0), channel(&out, 480, 2, 1))
}

#[test]
fn a_pan_at_the_centre_scales_each_side_by_the_square_root_of_a_half() {
    // Depth 0 keeps the position at the centre, where `cos(pi/4) = sin(pi/4)`: -3 dB each side.
    let (left, right) = gains(0.0);
    for n in [0, 100, 479] {
        near(left[n], FRAC_1_SQRT_2, 1e-12, "left");
        near(right[n], FRAC_1_SQRT_2, 1e-12, "right");
    }
}

#[test]
fn a_full_depth_pan_is_hard_right_at_the_crest_and_hard_left_at_the_trough() {
    // Position `p = u`: the left gain is `cos(pi/4 (1 + p))` and the right is `sin(pi/4 (1 + p))`.
    let (left, right) = gains(1.0);
    near(left[0], FRAC_1_SQRT_2, 1e-9, "the centre at the start");
    near(left[120], 0.0, 1e-9, "left at the crest");
    near(right[120], 1.0, 1e-9, "right at the crest");
    near(left[360], 1.0, 1e-9, "left at the trough");
    near(right[360], 0.0, 1e-9, "right at the trough");
}

#[test]
fn a_half_depth_pan_reaches_three_eighths_of_a_quarter_turn_either_side() {
    // Position 0.5 at the crest: theta = pi/4 * 1.5 = 3 pi / 8; position -0.5 at the trough:
    // theta = pi / 8.
    let (left, right) = gains(0.5);
    let crest = 3.0 * std::f64::consts::PI / 8.0;
    let trough = std::f64::consts::PI / 8.0;
    near(left[120], crest.cos(), 1e-9, "left at the crest");
    near(right[120], crest.sin(), 1e-9, "right at the crest");
    near(left[360], trough.cos(), 1e-9, "left at the trough");
    near(right[360], trough.sin(), 1e-9, "right at the trough");
}

#[test]
fn a_negative_depth_sweeps_the_opposite_way() {
    let (left, right) = gains(-1.0);
    near(left[120], 1.0, 1e-9, "left at the crest");
    near(right[360], 1.0, 1e-9, "right at the trough");
}

#[test]
fn a_negative_rate_sweeps_the_opposite_way() {
    // At -100 Hz the wave is `sin(-x)`: hard left where a positive rate is hard right.
    let (node, _) = pan::<f64>(-RATE_HZ, 1.0);
    let out = played_unwired(
        node,
        SHAPE,
        &script(1, 480, Source::Constant(1.0), Source::Silence),
    );
    near(
        channel(&out, 480, 2, 0)[120],
        1.0,
        1e-9,
        "left at frame 120",
    );
    near(
        channel(&out, 480, 2, 1)[360],
        1.0,
        1e-9,
        "right at frame 360",
    );
}

#[test]
fn the_power_of_a_source_in_both_channels_is_one_at_every_frame() {
    // The squares of the two gains sum to 1 wherever the position is.
    let (left, right) = gains(0.8);
    for (n, (l, r)) in left.iter().zip(&right).enumerate() {
        near(
            l * l + r * r,
            1.0,
            1e-12,
            &format!("the power at frame {n}"),
        );
    }
}

/// The output of a stereo auto-pan over noise with `controls` on its control inputs.
fn modulated(rate: f64, depth_value: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = pan::<f64>(rate, depth_value);
    let mut step = Step::new(480, Source::Noise(0.5), Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 8])
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    // The depth ramps for a grid step from the cell's value to the moved one; after it the stream
    // is that of the cell at the moved value. Each block lists two planes, so the first 16 frames
    // of each block's left plane are the ones to skip: compare channel 0 from frame 16 and channel 1
    // likewise.
    let cases: [(&str, usize, Source, [f64; 2]); 2] = [
        ("rate", 0, Source::Constant(1.0), [10.0, 0.5]),
        ("depth", 1, Source::Constant(0.25), [5.0, 0.75]),
    ];
    for (name, input, offset, [rate, depth_value]) in cases {
        let by_input = modulated(5.0, 0.5, &[(input, offset)]);
        let by_cell = modulated(rate, depth_value, &[]);
        for c in 0..2 {
            same_after(
                &channel(&by_input, 480, 2, c),
                &channel(&by_cell, 480, 2, c),
                16,
                1e-9,
                name,
            );
        }
    }
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let plain = modulated(5.0, 0.5, &[]);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for input in 0..2 {
            let bent = modulated(5.0, 0.5, &[(input, Source::Constant(bad))]);
            same_bits(&plain, &bent, &format!("{bad} on input {input}"));
        }
    }
}

#[test]
fn a_depth_written_to_the_cell_reaches_its_value_in_one_grid_step() {
    // A rate of 0 parks the wave at its zero, the centre. Before frame 64 (a grid point) the cells
    // go to 100 Hz and depth 1: the wave starts to move at frame 64 and reaches its crest at 184,
    // while the depth goes from 0 to 1 in a line over 16 frames.
    let (node, controls) = pan::<f64>(0.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 4 {
            controls.rate.store(Hz::new(RATE_HZ));
            controls.depth.store(depth(1.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(40, 16, Source::Constant(1.0), Source::Silence),
    );
    let left = channel(&out, 16, 2, 0);
    near(left[63], FRAC_1_SQRT_2, 1e-12, "before the write");
    near(left[64 + 120], 0.0, 1e-9, "left at the crest, full depth");
    // At frame 69 the ramp has not finished, so the position is short of the full depth's.
    let early = 64 + 5;
    let u = (std::f64::consts::TAU * RATE_HZ * 5.0 / 48_000.0).sin();
    let full = (std::f64::consts::FRAC_PI_4 * (1.0 + u)).cos();
    assert!(
        (left[early] - full).abs() > 1e-4,
        "frame {early}: {} is the full depth's gain",
        left[early]
    );
}

#[test]
fn the_auto_pan_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame() {
    // The rate input steps from 0 to +1 octave at frame 40, inside the stretch 32..48 whose first
    // frame still reads 0: the rate doubles at frame 48.
    let signal = Source::Noise(0.5);
    let step = Step::new(128, signal, Source::Silence).with_control(0, Source::Step(40));
    let (node, _) = pan::<f64>(RATE_HZ, 0.5);
    let got = played_unwired(node, SHAPE, &[step]);

    let aim = |rate| dsp::AutoPanControls {
        rate: Hz::new(rate),
        depth: depth(0.5),
    };
    let mut bare = dsp::AutoPan::new(
        SampleRate::HZ_48000,
        LfoWave::Sine,
        &aim(RATE_HZ),
        Samples::new(16),
    );
    let want = through_runner(
        ChannelCount::STEREO,
        signal,
        128,
        &[0..48, 48..128],
        |i, block| {
            if i == 1 {
                bare.retarget(&aim(2.0 * RATE_HZ));
            }
            let zeros = [0.0; 128];
            let rate = Modulation {
                law: Offset::Octaves,
                frames: &zeros,
            };
            let depth = Modulation {
                law: Offset::Linear,
                frames: &zeros,
            };
            bare.process(dsp::AutoPanSignals { rate, depth }, block)
                .unwrap();
        },
    );
    for (c, stream) in want.iter().enumerate() {
        same_bits(
            &channel(&got, 128, 2, c),
            stream,
            "the auto-pan against the dsp aimed at 48",
        );
    }
}

#[test]
fn the_ports_are_the_stereo_signal_then_the_rate_input_then_the_depth_input_then_the_output() {
    let (mut node, _) = AutoPan::<f32>::new(LfoWave::Sine, Hz::new(1.0), depth(1.0));
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(
        maps,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn an_auto_pan_is_skipped_after_the_first_silent_block_and_honouring_it_gives_the_same_bits() {
    let summary = idle_is_honest(
        || {
            let (node, controls) = AutoPan::<f32>::new(LfoWave::Triangle, Hz::new(3.0), depth(1.0));
            Instance::new(node).with_tweak_at(9600, move || {
                controls.depth.store(depth(0.4));
            })
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 400),
    );
    assert!(
        summary.skipped > 600,
        "skipped in {} blocks",
        summary.skipped
    );
}

/// An auto-pan whose cells move before every block.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls) = AutoPan::<F>::new(LfoWave::Triangle, Hz::new(1.0), depth(1.0));
    Instance::new(node).with_tweak(move |block| {
        controls.rate.store(Hz::new(1.0 + (block % 7) as f64 * 3.0));
        controls.depth.store(depth(
            0.1 * (1 + block % 9) as f64 * if block % 2 == 0 { 1.0 } else { -1.0 },
        ));
    })
}

fn every_check<F: Float>() {
    let config = RenderConfig::default();
    writes_every_output_sample(moving::<F>, SHAPE, config);
    non_finite_input_does_not_latch(moving::<F>, SHAPE, config);
    silent_control_equals_cell(moving::<F>, SHAPE, config);
    output_does_not_depend_on_the_cut(moving::<F>, SHAPE, config);
    process_does_not_allocate(moving::<F>, SHAPE, config);
}

#[test]
fn the_auto_pan_passes_the_checks_at_f32() {
    every_check::<f32>();
}

#[test]
fn the_auto_pan_passes_the_checks_at_f64() {
    every_check::<f64>();
}

#[test]
fn the_auto_pan_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        writes_every_output_sample(moving::<f32>, SHAPE, config);
        non_finite_input_does_not_latch(moving::<f32>, SHAPE, config);
        silent_control_equals_cell(moving::<f32>, SHAPE, config);
        output_does_not_depend_on_the_cut(moving::<f32>, SHAPE, config);
    }
}

/// The bound on the difference of the f32 and f64 output over noise of amplitude 0.5 while the
/// cells move.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_auto_pan_stream() {
    f32_agrees_with_f64(
        moving::<f32>,
        moving::<f64>,
        SHAPE,
        RenderConfig::default(),
        WIDTH_BOUND,
    );
}
