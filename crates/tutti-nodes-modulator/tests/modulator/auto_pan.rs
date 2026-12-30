//! The auto-pan: the equal-power gains at stated positions, the controls and their ranges, and the
//! checks every node passes.

use crate::support::{
    assert_near, assert_same_after, assert_same_bits, channel, played, played_unwired, script,
};
use std::f64::consts::{FRAC_1_SQRT_2, TAU};
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_modulator::{AutoPan, AutoPanControls, LfoWave};
use tutti_units::{Bipolar, Hz, SampleRate, Samples};

/// One stereo signal input and the rate and depth control inputs.
const SHAPE: Shape = Shape::new(1, 2);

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
        assert_near(left[n], FRAC_1_SQRT_2, 1e-12, "left");
        assert_near(right[n], FRAC_1_SQRT_2, 1e-12, "right");
    }
}

#[test]
fn a_full_depth_pan_is_hard_right_at_the_crest_and_hard_left_at_the_trough() {
    // Position `p = u`: the left gain is `cos(pi/4 (1 + p))` and the right is `sin(pi/4 (1 + p))`.
    let (left, right) = gains(1.0);
    assert_near(left[0], FRAC_1_SQRT_2, 1e-9, "the centre at the start");
    assert_near(left[120], 0.0, 1e-9, "left at the crest");
    assert_near(right[120], 1.0, 1e-9, "right at the crest");
    assert_near(left[360], 1.0, 1e-9, "left at the trough");
    assert_near(right[360], 0.0, 1e-9, "right at the trough");
}

#[test]
fn a_half_depth_pan_reaches_three_eighths_of_a_quarter_turn_either_side() {
    // Position 0.5 at the crest: theta = pi/4 * 1.5 = 3 pi / 8; position -0.5 at the trough:
    // theta = pi / 8.
    let (left, right) = gains(0.5);
    let crest = 3.0 * std::f64::consts::PI / 8.0;
    let trough = std::f64::consts::PI / 8.0;
    assert_near(left[120], crest.cos(), 1e-9, "left at the crest");
    assert_near(right[120], crest.sin(), 1e-9, "right at the crest");
    assert_near(left[360], trough.cos(), 1e-9, "left at the trough");
    assert_near(right[360], trough.sin(), 1e-9, "right at the trough");
}

#[test]
fn a_negative_depth_sweeps_the_opposite_way() {
    let (left, right) = gains(-1.0);
    assert_near(left[120], 1.0, 1e-9, "left at the crest");
    assert_near(right[360], 1.0, 1e-9, "right at the trough");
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
    assert_near(
        channel(&out, 480, 2, 0)[120],
        1.0,
        1e-9,
        "left at frame 120",
    );
    assert_near(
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
        assert_near(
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
    let mut step = InputBlock::new(480, Source::Noise(0.5), Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 8])
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    // The rate adds octaves and the depth adds to the depth, from the first frame: an input is not
    // ramped.
    let cases: [(&str, usize, Source, [f64; 2]); 2] = [
        ("rate", 0, Source::Constant(1.0), [10.0, 0.5]),
        ("depth", 1, Source::Constant(0.25), [5.0, 0.75]),
    ];
    for (name, input, offset, [rate, depth_value]) in cases {
        let by_input = modulated(5.0, 0.5, &[(input, offset)]);
        let by_cell = modulated(rate, depth_value, &[]);
        for c in 0..2 {
            assert_same_after(
                &channel(&by_input, 480, 2, c),
                &channel(&by_cell, 480, 2, c),
                0,
                1e-9,
                name,
            );
        }
    }
}

#[test]
fn zero_and_non_finite_control_inputs_give_the_bits_of_the_cell_alone() {
    let plain = modulated(5.0, 0.5, &[]);
    for value in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for input in 0..2 {
            let wired = modulated(5.0, 0.5, &[(input, Source::Constant(value))]);
            assert_same_bits(&plain, &wired, &format!("{value} on input {input}"));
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
    assert_near(left[63], FRAC_1_SQRT_2, 1e-12, "before the write");
    assert_near(left[64 + 120], 0.0, 1e-9, "left at the crest, full depth");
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
fn the_auto_pan_takes_a_cell_written_between_grid_points_at_the_next_one() {
    // A rate of 0 parks the wave at its zero, where the position is the centre for any depth, so the
    // rate is written: from 0 to 3 kHz (16 frames a cycle) at frame 40, inside the stretch 32..48.
    // The wave starts at frame 48 and is at its crest 4 frames on.
    let (node, controls) = pan::<f64>(0.0, 1.0);
    let instance = Instance::new(node).with_tweak_at(40, move || {
        controls.rate.store(Hz::new(3_000.0));
    });
    let out = played(
        instance,
        SHAPE,
        &script(1, 128, Source::Constant(1.0), Source::Silence),
    );
    let right = channel(&out, 128, 2, 1);
    assert_near(right[48], FRAC_1_SQRT_2, 1e-9, "the start of the wave");
    assert_near(right[52], 1.0, 1e-9, "the crest");
}

/// The left and right gains of a position `p` under the equal-power law.
fn equal_power_gains(p: f64) -> [f64; 2] {
    let theta = std::f64::consts::FRAC_PI_4 * (1.0 + p);
    [theta.cos(), theta.sin()]
}

#[test]
fn a_sine_on_the_rate_input_and_on_the_depth_input_moves_the_position_frame_by_frame() {
    // A cell of 100 Hz and a depth of 0.5. The step of frame k is 100 * 2^sin(2 pi k / 100) Hz, and
    // the depth of frame n is `0.5 + sin(2 pi n / 20)` clamped into -1..=1.
    let (node, _) = pan::<f64>(RATE_HZ, 0.5);
    let step = InputBlock::new(512, Source::Constant(1.0), Source::Silence)
        .with_control(0, Source::Sine(0.01))
        .with_control(1, Source::Sine(0.05));
    let out = played_unwired(node, SHAPE, &[step]);
    let sides = [channel(&out, 512, 2, 0), channel(&out, 512, 2, 1)];
    let mut cycles = 0.0;
    for n in 0..512 {
        let d = (0.5 + (TAU * 0.05 * n as f64).sin()).clamp(-1.0, 1.0);
        let want = equal_power_gains(d * (TAU * cycles).sin());
        for (side, want) in sides.iter().zip(want) {
            assert_near(side[n], want, 1e-6, &format!("frame {n}"));
        }
        cycles += RATE_HZ * (TAU * 0.01 * n as f64).sin().exp2() / 48_000.0;
    }
}

#[test]
fn a_depth_written_under_a_wired_depth_input_still_ramps() {
    // The wave at its crest has the position equal to the depth. A rate of 0 parks it at its zero,
    // so the wave is run to its crest first: at 3 kHz, frame 68 is a crest. The cell goes from 0 to
    // 0.5 before frame 64, in a line over 16 frames, under +0.5 on the input.
    let (node, controls) = pan::<f64>(3_000.0, 0.0);
    let instance = Instance::new(node).with_tweak_at(64, move || {
        controls.depth.store(depth(0.5));
    });
    let step = InputBlock::new(16, Source::Constant(1.0), Source::Silence)
        .with_control(1, Source::Constant(0.5));
    let out = played(instance, SHAPE, &vec![step; 8]);
    let right: Vec<f64> = out
        .chunks(32)
        .flat_map(|block| block[16..].to_vec())
        .collect();
    assert_near(
        right[52],
        equal_power_gains(0.5)[1],
        1e-9,
        "a crest before the write",
    );
    assert!(
        right[68] > equal_power_gains(0.5)[1] && right[68] < 1.0,
        "a crest inside the ramp {}",
        right[68]
    );
    assert_near(right[84], 1.0, 1e-9, "a crest after the ramp");
}
#[test]
fn the_ports_are_the_stereo_signal_then_the_rate_input_then_the_depth_input_then_the_output() {
    let (mut node, _) = AutoPan::<f32>::new(LfoWave::Sine, Hz::new(1.0), depth(1.0));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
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
    )
    .unwrap();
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
    writes_every_output_sample(moving::<F>, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(moving::<F>, SHAPE, config).unwrap();
    silent_control_equals_knob(moving::<F>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(moving::<F>, SHAPE, config).unwrap();
    process_does_not_allocate(moving::<F>, SHAPE, config).unwrap();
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
        writes_every_output_sample(moving::<f32>, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(moving::<f32>, SHAPE, config).unwrap();
        silent_control_equals_knob(moving::<f32>, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(moving::<f32>, SHAPE, config).unwrap();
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
        None,
        WIDTH_BOUND,
    )
    .unwrap();
}

#[test]
fn a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    // Noise on the signal and the control inputs, a new value every frame, and a write of a cell
    // between two points of the grid. 8704 frames are a whole number of blocks of 1, 17, 64 and
    // 512.
    const FRAMES: usize = 8_704;
    let play = |block: usize| {
        let (node, controls) = pan::<f64>(RATE_HZ, 0.5);
        let instance = Instance::new(node).with_tweak_at(3_001, move || {
            controls.depth.store(depth(-0.75));
        });
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(1.0))
            .with_control(1, Source::Noise(0.5));
        played(instance, SHAPE, &vec![step; FRAMES / block])
    };
    // The output lists the two planes of each call, and the write splits the block it falls in
    // into two calls.
    let planes = |out: Vec<f64>, block: usize| -> [Vec<f64>; 2] {
        let mut planes = [Vec::new(), Vec::new()];
        let mut at = 0;
        for start in (0..FRAMES).step_by(block) {
            let end = start + block;
            let split = if (start + 1..end).contains(&3_001) {
                3_001
            } else {
                end
            };
            for length in [split - start, end - split] {
                for plane in &mut planes {
                    plane.extend_from_slice(&out[at..at + length]);
                    at += length;
                }
            }
        }
        planes
    };
    let whole = planes(play(64), 64);
    for block in [1, 17, 512] {
        for (plane, (a, b)) in whole.iter().zip(planes(play(block), block)).enumerate() {
            assert_same_bits(a, &b, &format!("block {block}, plane {plane}"));
        }
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_with_audio_rate_control_inputs() {
    let step = |signal, control: Source| {
        InputBlock::new(64, signal, Source::Silence)
            .with_control(0, control)
            .with_control(1, control)
    };
    let mut script = Vec::new();
    for control in [Source::Noise(0.5), Source::Sine(0.01), Source::Silence] {
        script.extend(vec![step(Source::Noise(0.5), control); 3]);
        script.extend(vec![step(Source::Silence, control); 2]);
        script.extend(vec![step(Source::Silence, Source::Silence); 400]);
    }
    let summary = idle_is_honest(
        || {
            let (node, _) = pan::<f32>(RATE_HZ, 0.5);
            Instance::new(node)
        },
        SHAPE,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(
        summary.skipped > 600,
        "skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn an_auto_pan_first_called_mid_stream_plays_its_wave_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(pan::<f64>(RATE_HZ, 0.75).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
