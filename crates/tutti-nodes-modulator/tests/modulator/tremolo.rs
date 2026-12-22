//! The tremolo: the gain at the crest and the trough of the wave for a stated depth, the controls and
//! their ranges, and the checks every node passes.

use crate::support::{
    channel, near, played, played_unwired, same_after, same_bits, script, through_runner,
};
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{Node, RenderConfig, RenderMode};
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_cell, sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_modulator::{LfoWave, Tremolo, TremoloControls};
use tutti_units::{Bipolar, Hz, SampleRate, Samples};

/// One signal input and the rate and depth control inputs.
const SHAPE: Shape = Shape {
    signals: 1,
    controls: 2,
};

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
        near(gain[120], 1.0, 1e-9, "the crest");
        near(gain[360], 1.0 - d, 1e-9, "the trough");
        near(gain[0], 1.0 - d / 2.0, 1e-9, "the start");
        near(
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
    near(gain[120], 0.25, 1e-9, "the crest");
    near(gain[360], 1.0, 1e-9, "the trough");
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
        assert_eq!(y.to_bits(), Source::Noise(0.5).at(0, 0, n as u64).to_bits());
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
    near(gain[120], 0.0, 1e-9, "the trough at frame 120");
    near(gain[360], 1.0, 1e-9, "the crest at frame 360");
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
    same_bits(&left, &right, "the two channels");
    near(left[360], 0.0, 1e-9, "the trough");
}

/// The output of a mono tremolo over noise with `controls` on its control inputs.
fn modulated(rate: f64, depth_value: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = tremolo::<f64>(rate, depth_value);
    let mut step = Step::new(480, Source::Noise(0.5), Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 8])
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    // The depth ramps for a grid step from the cell's value to the moved one; after it the stream
    // is that of the cell at the moved value. The rate adds octaves, the depth adds to the depth.
    let cases: [(&str, usize, Source, [f64; 2]); 2] = [
        ("rate", 0, Source::Constant(1.0), [10.0, 0.5]),
        ("depth", 1, Source::Constant(0.25), [5.0, 0.75]),
    ];
    for (name, input, offset, [rate, depth_value]) in cases {
        let by_input = modulated(5.0, 0.5, &[(input, offset)]);
        let by_cell = modulated(rate, depth_value, &[]);
        same_after(&by_input, &by_cell, 16, 1e-9, name);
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
fn a_depth_moved_beyond_one_reads_as_one() {
    // A depth of 0.5 and an input of +7 is 7.5, which reads as 1: the gain falls to 0 at the trough.
    let (node, _) = tremolo::<f64>(RATE_HZ, 0.5);
    let step = Step::new(480, Source::Constant(1.0), Source::Silence)
        .with_control(1, Source::Constant(7.0));
    let gain = played_unwired(node, SHAPE, &[step; 2]);
    near(gain[360], 0.0, 1e-9, "the trough");
    near(gain[480 + 120], 1.0, 1e-9, "the crest");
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
    near(out[63], 1.0, 1e-12, "before the write");
    assert!(
        out[64] < 1.0 && out[64] > 0.5,
        "the first frame {}",
        out[64]
    );
    for gain in &out[80..] {
        near(*gain, 0.5, 1e-12, "after the ramp");
    }
}

#[test]
fn the_tremolo_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame() {
    // The rate input steps from 0 to +1 octave at frame 40, inside the stretch 32..48 whose first
    // frame still reads 0: the rate doubles at frame 48.
    let signal = Source::Noise(0.5);
    let step = Step::new(128, signal, Source::Silence).with_control(0, Source::Step(40));
    let (node, _) = tremolo::<f64>(RATE_HZ, 0.5);
    let got = played_unwired(node, SHAPE, &[step]);

    let aim = |rate| dsp::TremoloControls {
        rate: Hz::new(rate),
        depth: depth(0.5),
    };
    let mut bare = dsp::Tremolo::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        LfoWave::Sine,
        &aim(RATE_HZ),
        Samples::new(16),
    );
    let want = through_runner(
        ChannelCount::MONO,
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
            bare.process(dsp::TremoloSignals { rate, depth }, block)
                .unwrap();
        },
    );
    same_bits(&got, &want[0], "the tremolo against the dsp aimed at 48");
}

#[test]
fn the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_output() {
    let (mut node, _) =
        Tremolo::<f32>::new(ChannelMap::STEREO, LfoWave::Sine, Hz::new(5.0), depth(0.5));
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
    );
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
    writes_every_output_sample(make, SHAPE, config);
    non_finite_input_does_not_latch(make, SHAPE, config);
    silent_control_equals_cell(make, SHAPE, config);
    output_does_not_depend_on_the_cut(make, SHAPE, config);
    process_does_not_allocate(make, SHAPE, config);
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
        writes_every_output_sample(make, SHAPE, config);
        non_finite_input_does_not_latch(make, SHAPE, config);
        silent_control_equals_cell(make, SHAPE, config);
        output_does_not_depend_on_the_cut(make, SHAPE, config);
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
        WIDTH_BOUND,
    );
}
