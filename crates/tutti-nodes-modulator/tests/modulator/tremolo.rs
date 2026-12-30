//! The tremolo: the gain at the crest and the trough of the wave for a stated depth, the controls and
//! their ranges, and the checks every node passes.

use crate::support::{
    assert_near, assert_same_after, assert_same_bits, channel, played, played_unwired, script,
};
use std::f64::consts::TAU;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_modulator::{LfoWave, Tremolo, TremoloControls};
use tutti_units::{Bipolar, Hz, SampleRate, Samples};

/// One signal input and the rate and depth control inputs.
const SHAPE: Shape = Shape::new(1, 2);

/// The wave's period of the figures below: 100 Hz at 48 kHz is 480 frames, the crest at frame 120
/// and the trough at frame 360.
const RATE_HZ: f64 = 100.0;

fn depth(value: f64) -> Bipolar {
    Bipolar::new(value).unwrap()
}

/// A mono sine tremolo at `rate` and `depth`, and its cells.
fn tremolo<F: Float>(rate: f64, depth_value: f64) -> (Tremolo<F>, TremoloControls) {
    Tremolo::new(
        ChannelMap::MONO,
        LfoWave::Sine,
        Hz::new(rate),
        depth(depth_value),
    )
}

/// The gain a mono tremolo of `depth` at 100 Hz gives to a constant input of 1 over two cycles.
fn gains(depth_value: f64) -> Vec<f64> {
    let (node, _) = tremolo::<f64>(RATE_HZ, depth_value);
    played_unwired(
        node,
        SHAPE,
        &script(4, 480, Source::Constant(1.0), Source::Silence),
    )
}

#[test]
fn a_tremolo_at_a_stated_depth_has_gain_one_at_the_crest_and_one_minus_the_depth_at_the_trough() {
    // Gain `1 - d (1 - u) / 2` for the wave `u`: 1 at the crest (frame 120) and `1 - d` at the
    // trough (frame 360), and `1 - d / 2` at the start, where the sine is at zero.
    for d in [1.0, 0.5, 0.25] {
        let gain = gains(d);
        assert_near(gain[120], 1.0, 1e-9, "the crest");
        assert_near(gain[360], 1.0 - d, 1e-9, "the trough");
        assert_near(gain[0], 1.0 - d / 2.0, 1e-9, "the start");
        assert_near(
            gain[480 + 360],
            1.0 - d,
            1e-9,
            "the trough of the second cycle",
        );
    }
}

#[test]
fn a_negative_depth_swings_the_gain_the_other_way() {
    // Gain `1 - |d| (1 + u) / 2`: 1 at the trough and `1 - |d|` at the crest.
    let gain = gains(-0.75);
    assert_near(gain[120], 0.25, 1e-9, "the crest");
    assert_near(gain[360], 1.0, 1e-9, "the trough");
}

#[test]
fn a_depth_of_zero_passes_the_signal_unchanged() {
    let (node, _) = tremolo::<f64>(RATE_HZ, 0.0);
    let out = played_unwired(
        node,
        SHAPE,
        &script(3, 100, Source::Noise(0.5), Source::Silence),
    );
    for (n, y) in out.iter().enumerate() {
        assert_eq!(
            y.to_bits(),
            Source::Noise(0.5).sample_at(0, 0, n as u64).to_bits()
        );
    }
}

#[test]
fn a_negative_rate_runs_the_wave_backwards() {
    // At -100 Hz the wave is `sin(-x)`: the trough where a positive rate has its crest.
    let (node, _) = tremolo::<f64>(-RATE_HZ, 1.0);
    let gain = played_unwired(
        node,
        SHAPE,
        &script(1, 480, Source::Constant(1.0), Source::Silence),
    );
    assert_near(gain[120], 0.0, 1e-9, "the trough at frame 120");
    assert_near(gain[360], 1.0, 1e-9, "the crest at frame 360");
}

#[test]
fn every_channel_has_the_same_gain() {
    let (node, _) = Tremolo::<f64>::new(
        ChannelMap::STEREO,
        LfoWave::Sine,
        Hz::new(RATE_HZ),
        depth(1.0),
    );
    let out = played_unwired(
        node,
        SHAPE,
        &script(1, 480, Source::Constant(1.0), Source::Silence),
    );
    let (left, right) = (channel(&out, 480, 2, 0), channel(&out, 480, 2, 1));
    assert_same_bits(&left, &right, "the two channels");
    assert_near(left[360], 0.0, 1e-9, "the trough");
}

/// The output of a mono tremolo over noise with `controls` on its control inputs.
fn modulated(rate: f64, depth_value: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = tremolo::<f64>(rate, depth_value);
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
        assert_same_after(&by_input, &by_cell, 0, 1e-9, name);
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
fn a_depth_moved_beyond_one_reads_as_one() {
    // A depth of 0.5 and an input of +7 is 7.5, which reads as 1: the gain falls to 0 at the trough.
    let (node, _) = tremolo::<f64>(RATE_HZ, 0.5);
    let step = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_control(1, Source::Constant(7.0));
    let gain = played_unwired(node, SHAPE, &[step; 2]);
    assert_near(gain[360], 0.0, 1e-9, "the trough");
    assert_near(gain[480 + 120], 1.0, 1e-9, "the crest");
}

#[test]
fn a_depth_written_to_the_cell_reaches_its_value_in_one_grid_step() {
    // A rate of 0 parks the wave at its zero, so the gain is `1 - |d| / 2`. Written before frame 64
    // (a grid point), the depth goes from 0 to 1 in a line over 16 frames: the gain is still between
    // 1 and 0.5 at the first frame, and 0.5 from frame 80 on.
    let (node, controls) = tremolo::<f64>(0.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 4 {
            controls.depth.store(depth(1.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(8, 16, Source::Constant(1.0), Source::Silence),
    );
    assert_near(out[63], 1.0, 1e-12, "before the write");
    assert!(
        out[64] < 1.0 && out[64] > 0.5,
        "the first frame {}",
        out[64]
    );
    for gain in &out[80..] {
        assert_near(*gain, 0.5, 1e-12, "after the ramp");
    }
}

#[test]
fn the_tremolo_takes_a_cell_written_between_grid_points_at_the_next_one() {
    // A rate of 0 parks the wave at its zero, so the gain is `1 - d / 2`. The depth is written from
    // 0 to 1 at frame 40, inside the stretch 32..48: the gain leaves 1 at frame 48.
    let (node, controls) = tremolo::<f64>(0.0, 0.0);
    let instance = Instance::new(node).with_tweak_at(40, move || {
        controls.depth.store(depth(1.0));
    });
    let out = played(
        instance,
        SHAPE,
        &script(1, 128, Source::Constant(1.0), Source::Silence),
    );
    assert_near(out[47], 1.0, 1e-12, "before the grid point");
    assert!(out[48] < 1.0, "the first frame {}", out[48]);
}

#[test]
fn a_sine_on_the_depth_input_moves_the_gain_frame_by_frame() {
    // A rate of 0 parks the wave at its zero, so the gain of frame n is `1 - |d| / 2` for the depth
    // `d = 0.25 + sin(2 pi n / 20)`, clamped into -1..=1.
    let (node, _) = tremolo::<f64>(0.0, 0.25);
    let step = InputBlock::new(64, Source::Constant(1.0), Source::Silence)
        .with_control(1, Source::Sine(0.05));
    let out = played_unwired(node, SHAPE, &vec![step; 4]);
    for (n, y) in out.iter().enumerate() {
        let d = (0.25 + (TAU * 0.05 * n as f64).sin()).clamp(-1.0, 1.0);
        assert_near(*y, 1.0 - d.abs() / 2.0, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn a_sine_on_the_rate_input_moves_the_wave_frame_by_frame() {
    // At a depth of 1 the gain is `(1 + u) / 2`. The step of frame k is 100 * 2^sin(2 pi k / 100)
    // Hz, and the wave at frame n is the sine of the sum of the steps of the frames before it.
    let (node, _) = tremolo::<f64>(RATE_HZ, 1.0);
    let step = InputBlock::new(64, Source::Constant(1.0), Source::Silence)
        .with_control(0, Source::Sine(0.01));
    let out = played_unwired(node, SHAPE, &vec![step; 32]);
    let mut cycles = 0.0;
    for (n, y) in out.iter().enumerate() {
        let want = (1.0 + (TAU * cycles).sin()) / 2.0;
        assert_near(*y, want, 1e-6, &format!("frame {n}"));
        cycles += RATE_HZ * (TAU * 0.01 * n as f64).sin().exp2() / 48_000.0;
    }
}

#[test]
fn a_depth_written_under_a_wired_depth_input_still_ramps() {
    // A rate of 0 and +0.5 on the depth input: the gain is 0.75 at a depth of 0 in the cell. The
    // cell goes to 0.5 before frame 64, in a line over 16 frames, to a depth of 1, a gain of 0.5.
    let (node, controls) = tremolo::<f64>(0.0, 0.0);
    let instance = Instance::new(node).with_tweak_at(64, move || {
        controls.depth.store(depth(0.5));
    });
    let step = InputBlock::new(16, Source::Constant(1.0), Source::Silence)
        .with_control(1, Source::Constant(0.5));
    let out = played(instance, SHAPE, &vec![step; 8]);
    assert_near(out[63], 0.75, 1e-12, "before the write");
    assert!(
        out[64] < 0.75 && out[64] > 0.5,
        "the first frame {}",
        out[64]
    );
    for gain in &out[80..] {
        assert_near(*gain, 0.5, 1e-12, "after the ramp");
    }
}
#[test]
fn the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_output() {
    let (mut node, _) =
        Tremolo::<f32>::new(ChannelMap::STEREO, LfoWave::Sine, Hz::new(5.0), depth(0.5));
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
fn a_tremolo_is_skipped_after_the_first_silent_block_and_honouring_it_gives_the_same_bits() {
    // A triangle at 7 Hz over a stereo signal: a node that was skipped and not moved on would play
    // the second sound at the wrong phase. The depth moves in the middle of a silence.
    let summary = idle_is_honest(
        || {
            let (node, controls) = Tremolo::<f32>::new(
                ChannelMap::STEREO,
                LfoWave::Triangle,
                Hz::new(7.0),
                depth(0.8),
            );
            Instance::new(node).with_tweak_at(9600, move || {
                controls.depth.store(depth(-0.5));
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

/// A tremolo whose cells move before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Tremolo::<F>::new(map, LfoWave::Triangle, Hz::new(5.0), depth(0.5));
    Instance::new(node).with_tweak(move |block| {
        controls.rate.store(Hz::new(1.0 + (block % 7) as f64 * 3.0));
        controls.depth.store(depth(
            0.1 * (1 + block % 9) as f64 * if block % 2 == 0 { 1.0 } else { -1.0 },
        ));
    })
}

fn every_check<F: Float>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_tremolo_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_tremolo_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_tremolo_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_tremolo_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_tremolo_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        let make = || moving::<f32>(ChannelMap::MONO);
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        silent_control_equals_knob(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    }
}

/// The bound on the difference of the f32 and f64 output over noise of amplitude 0.5 while the
/// cells move.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_tremolo_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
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
        let (node, controls) = tremolo::<f64>(RATE_HZ, 0.5);
        let instance = Instance::new(node).with_tweak_at(3_001, move || {
            controls.depth.store(depth(-0.75));
        });
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(1.0))
            .with_control(1, Source::Noise(0.5));
        played(instance, SHAPE, &vec![step; FRAMES / block])
    };
    let whole = play(64);
    for block in [1, 17, 512] {
        assert_same_bits(&whole, &play(block), &format!("block {block}"));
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
            let (node, _) = tremolo::<f32>(RATE_HZ, 0.5);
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
fn a_tremolo_first_called_mid_stream_plays_its_wave_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(tremolo::<f64>(RATE_HZ, 0.75).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
