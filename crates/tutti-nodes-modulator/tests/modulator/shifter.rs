//! The frequency shifter: the frequency a sine moves to, measured by the phase of its correlation
//! with a sine of the wanted frequency, the image it leaves, the controls, and the checks every
//! node passes.

use crate::support::{
    assert_near, assert_same_after, assert_same_bits, channel, played, played_unwired, script, tone,
};
use std::f64::consts::TAU;
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock};
use tutti_dsp_modulator as dsp;
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_modulator::{FrequencyShifter, FrequencyShifterControls};
use tutti_units::{Db, Hz, SampleRate, Samples, Tail};

/// One signal input and the shift control input.
const SHAPE: Shape = Shape::new(1, 1);

/// The sample rate of the tests.
const RATE: f64 = 48_000.0;

/// The most the unwanted sideband is of the wanted one inside the quadrature band: `tan(e / 2)` for
/// the dsp's phase error `e` of 0.01228 radians, which is 0.00614, with a little room.
const IMAGE_BOUND: f64 = 0.0062;

/// A mono frequency shifter shifting by `shift`, and its cells.
fn shifter<F: Float>(shift: f64) -> (FrequencyShifter<F>, FrequencyShifterControls) {
    FrequencyShifter::new(ChannelMap::MONO, Hz::new(shift))
}

/// The output of a mono shifter by `shift` over a sine of `frequency` hertz of amplitude 1: 24
/// blocks of 480 frames.
fn shifted(frequency: f64, shift: f64) -> Vec<f64> {
    let (node, _) = shifter::<f64>(shift);
    played_unwired(
        node,
        SHAPE,
        &script(24, 480, Source::Sine(frequency / RATE), Source::Silence),
    )
}

/// The frequency of the strongest component of `signal` near `guess` hertz, and its amplitude, by
/// the phase of its correlation with a sine of exactly `guess` hertz over two windows of 4800 frames
/// that start 100 frames apart.
///
/// A component at `guess + e` hertz advances the phase of the correlation by `2 pi e 100 / fs` more
/// than the sine of `guess` does, and the other components of the signal, a whole number of cycles in
/// the window, correlate to zero. The first window starts at frame 4800, after the start-up of the network has died away.
fn offset_from(signal: &[f64], guess: f64) -> (f64, f64) {
    let cycles = guess / RATE;
    let (amplitude, first) = tone(signal, cycles, 4_800, 4_800);
    let (_, second) = tone(signal, cycles, 4_900, 4_800);
    // The sine of `guess` itself advances by `2 pi cycles 100` between the two windows, which `tone`
    // already takes out by referring each phase to frame 0 of the script: the difference is the
    // component's own drift from `guess`.
    let drift = (second - first + std::f64::consts::PI).rem_euclid(TAU) - std::f64::consts::PI;
    (drift * RATE / (TAU * 100.0), amplitude)
}

#[test]
fn a_sine_shifted_up_by_1_khz_comes_out_at_exactly_4_khz_at_the_amplitude_of_the_input() {
    let out = shifted(3_000.0, 1_000.0);
    let (offset, amplitude) = offset_from(&out, 4_000.0);
    assert!(offset.abs() < 1e-3, "off 4 kHz by {offset} Hz");
    assert_near(amplitude, 1.0, 0.01, "the amplitude at 4 kHz");
}

#[test]
fn a_sine_shifted_down_by_1_khz_comes_out_at_exactly_2_khz() {
    let out = shifted(3_000.0, -1_000.0);
    let (offset, amplitude) = offset_from(&out, 2_000.0);
    assert!(offset.abs() < 1e-3, "off 2 kHz by {offset} Hz");
    assert_near(amplitude, 1.0, 0.01, "the amplitude at 2 kHz");
}

#[test]
fn the_image_of_a_shift_is_under_0_0062_of_the_wanted_sine() {
    // Within the quadrature band the sideband that should not be made, at `|f - shift|`, is at most
    // `tan(e / 2)` of the wanted one at `f + shift`: -44 dB.
    for (frequency, shift) in [(3_000.0, 1_000.0), (3_000.0, -1_000.0), (500.0, 1_500.0)] {
        let out = shifted(frequency, shift);
        let wanted = tone(&out, (frequency + shift) / RATE, 4_800, 4_800).0;
        let image = tone(&out, (frequency - shift).abs() / RATE, 4_800, 4_800).0;
        assert!(
            image < IMAGE_BOUND * wanted,
            "{frequency} Hz shifted by {shift} Hz: the image is {image} of {wanted}"
        );
    }
}

#[test]
fn a_shift_of_zero_leaves_a_sine_at_its_frequency_and_amplitude() {
    // The in-phase chain is an all-pass: unit gain at every frequency.
    let out = shifted(3_000.0, 0.0);
    let (offset, amplitude) = offset_from(&out, 3_000.0);
    assert!(offset.abs() < 1e-3, "off 3 kHz by {offset} Hz");
    assert_near(amplitude, 1.0, 0.01, "the amplitude at 3 kHz");
}

/// The output of a mono shifter by `shift` over a sine at 3 kHz with `controls` on its control input.
fn modulated(shift: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = shifter::<f64>(shift);
    let mut step = InputBlock::new(480, Source::Sine(3_000.0 / RATE), Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 24])
}

#[test]
fn a_shift_input_of_plus_500_hz_adds_500_hz_to_the_cell() {
    let by_input = modulated(500.0, &[(0, Source::Constant(500.0))]);
    let by_cell = modulated(1_000.0, &[]);
    assert_same_after(&by_input, &by_cell, 0, 1e-12, "+500 Hz");
    let (offset, amplitude) = offset_from(&by_input, 4_000.0);
    assert!(offset.abs() < 1e-3, "off 4 kHz by {offset} Hz");
    assert_near(amplitude, 1.0, 0.01, "the amplitude at 4 kHz");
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
fn a_shift_written_to_the_cell_moves_the_output_from_the_next_block() {
    // Written to 1 kHz before the block at frame 4800 (a grid point): the sine is at 3 kHz before it
    // and, from frame 9600, past the start-up of the network, at 4 kHz.
    let (node, controls) = shifter::<f64>(0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 10 {
            controls.shift.store(Hz::new(1_000.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(40, 480, Source::Sine(3_000.0 / RATE), Source::Silence),
    );
    let before = tone(&out, 3_000.0 / RATE, 2_400, 2_400).0;
    let after = tone(&out, 4_000.0 / RATE, 9_600, 4_800).0;
    assert_near(before, 1.0, 0.01, "3 kHz before the write");
    assert_near(after, 1.0, 0.01, "4 kHz after the write");
}

#[test]
fn every_channel_is_shifted_by_the_same_carrier() {
    let (node, _) = FrequencyShifter::<f64>::new(ChannelMap::STEREO, Hz::new(1_000.0));
    let out = played_unwired(
        node,
        SHAPE,
        &script(4, 480, Source::Sine(3_000.0 / RATE), Source::Silence),
    );
    assert_same_bits(
        &channel(&out, 480, 2, 0),
        &channel(&out, 480, 2, 1),
        "the two channels",
    );
}

#[test]
fn the_carrier_takes_a_cell_written_between_grid_points_at_the_next_one() {
    // The shift is written from 0 to 1 kHz at frame 40, inside the stretch 32..48: the output is
    // that of the shifter left alone up to frame 48 and differs from the frames after it.
    let play = |write: bool| {
        let (node, controls) = shifter::<f64>(0.0);
        let instance = Instance::new(node).with_tweak_at(40, move || {
            if write {
                controls.shift.store(Hz::new(1_000.0));
            }
        });
        played(
            instance,
            SHAPE,
            &script(1, 128, Source::Constant(1.0), Source::Silence),
        )
    };
    let (moved, still) = (play(true), play(false));
    // The carrier is at phase 0 at frame 48, where both read it.
    assert_same_bits(&moved[..=48], &still[..=48], "up to the grid point");
    assert_ne!(moved[49].to_bits(), still[49].to_bits(), "after it");
}

#[test]
fn noise_on_the_shift_input_moves_the_shift_frame_by_frame() {
    // A sine at 3 kHz shifted by 1 kHz plus noise of 2 kHz of a new value every frame: the output
    // is the sine at the network's phase plus the carrier's, which is the sum of the shifts of the
    // frames before. The one unknown is the network's phase at 3 kHz, taken from the whole output.
    let (node, _) = shifter::<f64>(1_000.0);
    let noise = Source::Noise(2_000.0);
    let step =
        InputBlock::new(64, Source::Sine(3_000.0 / RATE), Source::Silence).with_control(0, noise);
    let out = played_unwired(node, SHAPE, &vec![step; 100]);
    let mut carrier = 0.0;
    let phases: Vec<f64> = (0..out.len())
        .map(|n| {
            let phase = TAU * (3_000.0 * n as f64 / RATE + carrier);
            // The control input is the port after the signal.
            carrier += (1_000.0 + noise.sample_at(1, 0, n as u64)) / RATE;
            phase
        })
        .collect();
    // The network is steady after 2000 frames.
    let (mut sin, mut cos) = (0.0, 0.0);
    for (y, phase) in out.iter().zip(&phases).skip(2_000) {
        sin += y * phase.sin();
        cos += y * phase.cos();
    }
    let network = cos.atan2(sin);
    for (n, (y, phase)) in out.iter().zip(&phases).enumerate().skip(2_000) {
        assert_near(*y, (phase + network).sin(), 0.02, &format!("frame {n}"));
    }
}
#[test]
fn the_ports_are_the_signal_then_the_shift_input_then_the_output() {
    let (mut node, _) = FrequencyShifter::<f32>::new(ChannelMap::STEREO, Hz::new(100.0));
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
fn a_frequency_shifter_is_skipped_once_its_networks_have_rung_out_and_honouring_it_gives_the_same_bits()
 {
    // The networks ring for 13460 frames to 120 dB down: 211 blocks of 64.
    let summary = idle_is_honest(
        || {
            let (node, _) = shifter::<f32>(100.0);
            Instance::new(node)
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 800),
    )
    .unwrap();
    assert!(
        summary.skipped > 500,
        "skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_frequency_shifter_reports_idle_when_the_dsps_tail_to_the_floor_has_run() {
    // The node reports once the silence covers the dsp's tail to 120 dB: a tail to a shallower
    // floor reports sooner, and one counted to 60 dB and doubled differs from it.
    let dsp_shifter = dsp::FrequencyShifter::<f64>::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        &dsp::FrequencyShifterControls {
            shift: Hz::new(100.0),
        },
    );
    let Tail::Finite(tail) = dsp_shifter.tail(Db::new(-120.0)) else {
        panic!("the shifter's tail is not finite");
    };
    let (node, _) = shifter::<f64>(100.0);
    let silent = tail.get().div_ceil(64) + 200;
    let mut steps = vec![InputBlock::new(64, Source::Impulse(0), Source::Silence)];
    steps.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        silent
    ]);
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    let want = silent - tail.get().div_ceil(64);
    assert!(
        (want - 1..=want + 1).contains(&rendered.skipped),
        "{} blocks skipped, want {want}",
        rendered.skipped
    );
}

/// A frequency shifter whose cell moves before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = FrequencyShifter::<F>::new(map, Hz::new(100.0));
    Instance::new(node).with_tweak(move |block| {
        controls
            .shift
            .store(Hz::new(-600.0 + 300.0 * (block % 9) as f64));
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
fn the_frequency_shifter_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_frequency_shifter_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_frequency_shifter_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_frequency_shifter_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_frequency_shifter_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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

/// The bound on the difference of the f32 and f64 output over noise of amplitude 0.5 while the cell
/// moves.
const WIDTH_BOUND: f64 = 1e-4;

#[test]
fn the_two_widths_play_the_same_frequency_shifter_stream() {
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
        let (node, controls) = shifter::<f64>(100.0);
        let instance = Instance::new(node).with_tweak_at(3_001, move || {
            controls.shift.store(Hz::new(-300.0));
        });
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(500.0));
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
        script.extend(vec![step(Source::Silence, Source::Silence); 800]);
    }
    let summary = idle_is_honest(
        || {
            let (node, _) = shifter::<f32>(100.0);
            Instance::new(node)
        },
        SHAPE,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(
        summary.skipped > 500,
        "skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_shifter_first_called_mid_stream_plays_its_carrier_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(shifter::<f64>(100.0).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
