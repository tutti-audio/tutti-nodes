//! The ring modulator: the sum and difference frequencies of two sines at stated amplitudes, the
//! carrier of a stated frequency, the controls and their ranges, and the checks every node passes.

use crate::support::{
    assert_near, assert_same_after, assert_same_bits, channel, played, played_unwired, script, tone,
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
use tutti_nodes_modulator::{RingModulator, RingModulatorControls};
use tutti_units::{Hz, SampleRate, Samples};

/// One signal input and the frequency control input.
const SHAPE: Shape = Shape::new(1, 1);

/// A mono ring modulator with its carrier at `frequency`, and its cells.
fn ring<F: Float>(frequency: f64) -> (RingModulator<F>, RingModulatorControls) {
    RingModulator::new(ChannelMap::MONO, Hz::new(frequency))
}

#[test]
fn two_sines_give_the_sum_and_the_difference_frequencies_at_half_the_amplitude() {
    // A sine of 1 at 1 kHz times a carrier at 3 kHz is `1/2 cos(2 pi 2000 n / fs) - 1/2 cos(2 pi 4000
    // n / fs)`: the difference (2 kHz) and the sum (4 kHz), each at 0.5, and no 1 kHz or 3 kHz. The
    // window of 4800 frames holds a whole number of cycles of each.
    let (node, _) = ring::<f64>(3_000.0);
    let out = played_unwired(
        node,
        SHAPE,
        &script(20, 480, Source::Sine(1_000.0 / 48_000.0), Source::Silence),
    );
    let amplitude_of = |hz: f64| tone(&out, hz / 48_000.0, 4_800, 4_800).0;
    assert_near(amplitude_of(2_000.0), 0.5, 1e-9, "the difference frequency");
    assert_near(amplitude_of(4_000.0), 0.5, 1e-9, "the sum frequency");
    assert_near(amplitude_of(1_000.0), 0.0, 1e-9, "the input");
    assert_near(amplitude_of(3_000.0), 0.0, 1e-9, "the carrier");
}

#[test]
fn a_carrier_of_a_quarter_cycle_a_frame_multiplies_by_the_sine_of_a_quarter_turn_per_frame() {
    // 12 kHz at 48 kHz: the carrier is 0, 1, 0, -1 over four frames.
    let (node, _) = ring::<f64>(12_000.0);
    let out = played_unwired(
        node,
        SHAPE,
        &script(1, 8, Source::Constant(2.0), Source::Silence),
    );
    let want = [0.0, 2.0, 0.0, -2.0, 0.0, 2.0, 0.0, -2.0];
    for (n, (got, want)) in out.iter().zip(want).enumerate() {
        assert_near(*got, want, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn every_channel_is_multiplied_by_the_same_carrier() {
    let (node, _) = RingModulator::<f64>::new(ChannelMap::STEREO, Hz::new(12_000.0));
    let out = played_unwired(
        node,
        SHAPE,
        &script(1, 8, Source::Constant(1.0), Source::Silence),
    );
    assert_same_bits(
        &channel(&out, 8, 2, 0),
        &channel(&out, 8, 2, 1),
        "the two channels",
    );
    assert_near(
        channel(&out, 8, 2, 0)[1],
        1.0,
        1e-9,
        "the carrier at frame 1",
    );
}

/// The output of a mono ring modulator over noise with `controls` on its control input.
fn modulated(frequency: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = ring::<f64>(frequency);
    let mut step = InputBlock::new(480, Source::Noise(0.5), Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 8])
}

#[test]
fn a_frequency_input_of_plus_one_octave_gives_the_output_of_the_cell_at_twice_the_frequency() {
    assert_same_after(
        &modulated(1_000.0, &[(0, Source::Constant(1.0))]),
        &modulated(2_000.0, &[]),
        0,
        1e-12,
        "+1 octave",
    );
}

#[test]
fn zero_and_non_finite_control_inputs_give_the_bits_of_the_cell_alone() {
    let plain = modulated(1_000.0, &[]);
    for value in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let wired = modulated(1_000.0, &[(0, Source::Constant(value))]);
        assert_same_bits(&plain, &wired, &format!("{value}"));
    }
}
#[test]
fn a_frequency_written_to_the_cell_moves_the_carrier_from_the_next_block() {
    // A carrier at 0 Hz holds its phase at 0 and the output is 0. Written to 12 kHz before the block
    // at frame 64 (a grid point), the carrier runs from phase 0 at that frame: 0, 1, 0, -1.
    let (node, controls) = ring::<f64>(0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 4 {
            controls.frequency.store(Hz::new(12_000.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(8, 16, Source::Constant(1.0), Source::Silence),
    );
    for gain in &out[..=64] {
        assert_near(*gain, 0.0, 1e-12, "before the write");
    }
    assert_near(out[65], 1.0, 1e-9, "a quarter turn on");
    assert_near(out[67], -1.0, 1e-9, "three quarters on");
}

#[test]
fn the_carrier_takes_a_cell_written_between_grid_points_at_the_next_one() {
    // A carrier at 0 Hz holds its phase at 0. Written to 12 kHz at frame 40, inside the stretch
    // 32..48, it runs from phase 0 at frame 48: 0, 1, 0, -1.
    let (node, controls) = ring::<f64>(0.0);
    let instance = Instance::new(node).with_tweak_at(40, move || {
        controls.frequency.store(Hz::new(12_000.0));
    });
    let out = played(
        instance,
        SHAPE,
        &script(1, 128, Source::Constant(1.0), Source::Silence),
    );
    for gain in &out[..=48] {
        assert_near(*gain, 0.0, 1e-12, "before the grid point");
    }
    assert_near(out[49], 1.0, 1e-9, "a quarter turn on");
    assert_near(out[51], -1.0, 1e-9, "three quarters on");
}

#[test]
fn a_sine_on_the_frequency_input_moves_the_carrier_frame_by_frame() {
    // A carrier at 1 kHz and a sine of +-1 octave at 100 frames a cycle: the step of frame k is
    // 1000 * 2^sin(2 pi k / 100) Hz, and the carrier at frame n is the sine of the sum of the steps
    // of the frames before it.
    let (node, _) = ring::<f64>(1_000.0);
    let step = InputBlock::new(64, Source::Constant(1.0), Source::Silence)
        .with_control(0, Source::Sine(0.01));
    let out = played_unwired(node, SHAPE, &vec![step; 32]);
    let mut cycles = 0.0;
    for (n, y) in out.iter().enumerate() {
        assert_near(*y, (TAU * cycles).sin(), 1e-6, &format!("frame {n}"));
        cycles += 1_000.0 * (TAU * 0.01 * n as f64).sin().exp2() / 48_000.0;
    }
}
#[test]
fn the_ports_are_the_signal_then_the_frequency_input_then_the_output() {
    let (mut node, _) = RingModulator::<f32>::new(ChannelMap::STEREO, Hz::new(440.0));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(maps, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn a_ring_modulator_is_skipped_after_the_first_silent_block_and_honouring_it_gives_the_same_bits() {
    // A carrier at 440 Hz, a negative sine half the time: the product of silence with it is a
    // negative zero where a skipped call writes a positive one, so the node writes exact zeros.
    let summary = idle_is_honest(
        || {
            let (node, _) = ring::<f32>(440.0);
            Instance::new(node)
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

/// A ring modulator whose cell moves before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = RingModulator::<F>::new(map, Hz::new(440.0));
    Instance::new(node).with_tweak(move |block| {
        controls
            .frequency
            .store(Hz::new(100.0 + 700.0 * (block % 6) as f64));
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
fn the_ring_modulator_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_ring_modulator_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_ring_modulator_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_ring_modulator_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_ring_modulator_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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

/// The bound on the difference of the f32 and f64 output over noise of amplitude 0.5.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_ring_modulator_stream() {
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
        let (node, controls) = ring::<f64>(1_000.0);
        let instance = Instance::new(node).with_tweak_at(3_001, move || {
            controls.frequency.store(Hz::new(1_500.0));
        });
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(0.5));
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
        InputBlock::new(64, signal, Source::Silence).with_control(0, control)
    };
    let mut script = Vec::new();
    for control in [Source::Noise(0.5), Source::Sine(0.01), Source::Silence] {
        script.extend(vec![step(Source::Noise(0.5), control); 3]);
        script.extend(vec![step(Source::Silence, control); 2]);
        script.extend(vec![step(Source::Silence, Source::Silence); 400]);
    }
    let summary = idle_is_honest(
        || {
            let (node, _) = ring::<f32>(440.0);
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
fn a_ring_modulator_first_called_mid_stream_plays_its_carrier_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(ring::<f64>(440.0).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
