//! The phaser: the break frequency at a stated frame, the notches of a stated setting, the
//! feedback's impulse response, the controls and their ranges, and the checks every node passes.

use crate::support::{
    RATE, amplitude, assert_near, assert_same_after, channel, played, played_unwired,
    played_with_config, script,
};
use core::num::NonZeroUsize;
use std::f64::consts::{PI, TAU};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_time_varying_delay::{
    Phaser as Design, PhaserControls as DesignControls, PhaserLayout, SweepRange,
};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::frames_to_rest;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_delay::{Phaser, PhaserControls};
use tutti_units::{Db, Feedback, Hz, Normalized, Phase, SampleRate, Samples, Tail};

/// One signal input and the rate, depth and feedback control inputs.
const SHAPE: Shape = Shape::new(1, 3);

fn stages(count: usize) -> NonZeroUsize {
    NonZeroUsize::new(count).unwrap()
}

/// A mono phaser of `count` stages over `range` with its cells at `rate`, `depth` and `feedback`.
fn phaser<F: Float>(
    count: usize,
    range: SweepRange,
    rate: f64,
    depth: f64,
    feedback: f64,
) -> (Phaser<F>, PhaserControls) {
    let (node, controls) = Phaser::new(ChannelMap::MONO, stages(count), range);
    controls.rate.store(Hz::new(rate));
    controls.depth.store(Normalized::new(depth).unwrap());
    controls.feedback.store(Feedback::new(feedback).unwrap());
    (node, controls)
}

fn sweep_range(min: f64, max: f64) -> SweepRange {
    SweepRange::new(Hz::new(min), Hz::new(max)).unwrap()
}

/// The coefficient `c = (g - 1) / (g + 1)`, `g = tan(pi f / fs)` of the all-pass `(c + z^-1) / (1 +
/// c z^-1)` whose phase is a quarter turn behind at `f`.
fn coefficient(f: f64, rate: f64) -> f64 {
    let g = (PI * f / rate).tan();
    (g - 1.0) / (g + 1.0)
}

#[test]
fn the_break_frequency_is_the_range_at_the_crest_and_the_trough_of_the_sweep() {
    // One stage at full depth and a rate of 20 Hz (a period of 2400 frames) over 200..4000 Hz: the
    // break frequency is `200 + 3800 (1 + sin(2 pi 20 n / 48000)) / 2`, which is 2100 Hz at frame
    // 0, 4000 Hz at 600 and 200 Hz at 1800. The first output of an impulse through one all-pass is
    // its coefficient `c`.
    for (frame, hz) in [(0, 2_100.0), (600, 4_000.0), (1_800, 200.0)] {
        let (node, _) = phaser::<f64>(1, SweepRange::DEFAULT, 20.0, 1.0, 0.0);
        let out = played_unwired(
            node,
            SHAPE,
            &script(12, 400, Source::Impulse(frame), Source::Silence),
        );
        assert_near(
            out[frame as usize],
            coefficient(hz, RATE),
            1e-9,
            &format!("the coefficient at frame {frame}"),
        );
    }
}

#[test]
fn a_depth_of_zero_parks_the_break_frequency_at_the_bottom_of_the_range() {
    let (node, _) = phaser::<f64>(1, SweepRange::DEFAULT, 20.0, 0.0, 0.0);
    let out = played_unwired(
        node,
        SHAPE,
        &script(12, 400, Source::Impulse(600), Source::Silence),
    );
    assert_near(out[600], coefficient(200.0, RATE), 1e-9, "the coefficient");
}

/// The amplitude of the sum of a sine of `hz` and the output of a phaser of `count` stages parked
/// at `break_hz`, in the last 9600 frames of 48000.
fn summed_amplitude(count: usize, break_hz: f64, hz: f64) -> f64 {
    let cycles = hz / RATE;
    let (node, _) = phaser::<f64>(count, sweep_range(break_hz, break_hz * 2.0), 0.0, 0.0, 0.0);
    let steps = script(100, 480, Source::Sine(cycles), Source::Silence);
    let wet = played_unwired(node, SHAPE, &steps);
    let sum: Vec<f64> = wet
        .iter()
        .enumerate()
        .map(|(n, y)| y + (TAU * cycles * n as f64).sin())
        .collect();
    amplitude(&sum, cycles, 9_600)
}

/// The notch `m` of a chain of `count` stages whose break frequency is `break_hz`:
/// `tan(pi f / fs) = g tan((2 m + 1) pi / (2 count))`, `g = tan(pi break_hz / fs)`.
fn notch(count: usize, break_hz: f64, m: usize) -> f64 {
    let g = (PI * break_hz / RATE).tan();
    let t = ((2 * m + 1) as f64 * PI / (2 * count) as f64).tan();
    RATE / PI * (g * t).atan()
}

#[test]
fn a_chain_of_four_stages_parked_at_1_khz_has_notches_at_the_frequencies_of_its_phase() {
    // Four stages fall two half turns, so the sum with the direct signal has two notches, at
    // tan(pi f / fs) = g tan(pi / 8) and g tan(3 pi / 8): 428 Hz and 6.5 kHz at 1 kHz.
    for m in 0..2 {
        let f = notch(4, 1_000.0, m);
        assert!(
            summed_amplitude(4, 1_000.0, f) < 1e-3,
            "the sum at the notch {m}, {f} Hz, is {}",
            summed_amplitude(4, 1_000.0, f)
        );
    }
    // At the break frequency the four quarter turns are one whole turn, and the sum is 1 + 1.
    assert_near(
        summed_amplitude(4, 1_000.0, 1_000.0),
        2.0,
        1e-3,
        "the sum at the break",
    );
}

#[test]
fn a_chain_of_two_stages_has_its_one_notch_at_the_break_frequency() {
    assert!(summed_amplitude(2, 1_500.0, 1_500.0) < 1e-3);
    assert_near(
        summed_amplitude(2, 1_500.0, 100.0),
        2.0,
        5e-2,
        "the sum near DC",
    );
}

#[test]
fn the_feedback_makes_the_impulse_response_of_the_chain_over_its_loop() {
    // One stage `A = (c + z^-1) / (1 + c z^-1)` in a loop of gain `f` has `H = A / (1 - f z^-1 A)
    // = (c + z^-1) / (1 + c (1 - f) z^-1 - f z^-2)`, the recurrence
    // `y[n] = b[n] - c (1 - f) y[n-1] + f y[n-2]` with `b = [c, 1]`.
    let (c, f) = (coefficient(1_000.0, RATE), 0.6);
    let (node, _) = phaser::<f64>(1, sweep_range(1_000.0, 2_000.0), 0.0, 0.0, f);
    let out = played_unwired(
        node,
        SHAPE,
        &script(8, 64, Source::Impulse(0), Source::Silence),
    );
    let mut want = [0.0f64; 512];
    for n in 0..want.len() {
        let b = [c, 1.0].get(n).copied().unwrap_or(0.0);
        let y1 = if n >= 1 { want[n - 1] } else { 0.0 };
        let y2 = if n >= 2 { want[n - 2] } else { 0.0 };
        want[n] = b - c * (1.0 - f) * y1 + f * y2;
    }
    for (n, (got, want)) in out.iter().zip(want).enumerate() {
        assert_near(*got, want, 1e-12, &format!("frame {n}"));
    }
}

#[test]
fn the_second_channel_of_a_quarter_cycle_spread_is_a_quarter_cycle_ahead() {
    // At frame 0 channel 0 is at the middle of the sweep, 2100 Hz, and channel 1, a quarter cycle
    // ahead, at the crest, 4000 Hz.
    let (node, controls) = Phaser::<f64>::new(ChannelMap::STEREO, stages(1), SweepRange::DEFAULT);
    controls.rate.store(Hz::new(20.0));
    controls.depth.store(Normalized::new(1.0).unwrap());
    controls.feedback.store(Feedback::NEUTRAL);
    let node = node.with_spread(Phase::new(0.25).unwrap());
    let out = played_unwired(
        node,
        SHAPE,
        &script(1, 400, Source::Impulse(0), Source::Silence),
    );
    assert_near(
        channel(&out, 400, 2, 0)[0],
        coefficient(2_100.0, RATE),
        1e-9,
        "channel 0",
    );
    assert_near(
        channel(&out, 400, 2, 1)[0],
        coefficient(4_000.0, RATE),
        1e-9,
        "channel 1",
    );
}

#[test]
fn a_range_above_the_ceiling_of_the_rate_is_kept_at_90_percent_of_nyquist() {
    // At 8 kHz the ceiling is 3600 Hz, under the range's 4000 Hz: the crest of the sweep, frame 100
    // of a 400-frame period, has the break frequency 3600 Hz.
    let (node, _) = phaser::<f64>(1, SweepRange::DEFAULT, 20.0, 1.0, 0.0);
    let config = RenderConfig::new(
        SampleRate::new(8_000.0).unwrap(),
        MaxBlock::new(Samples::new(512)).unwrap(),
        RenderMode::Realtime,
    );
    let out = played_with_config(
        Instance::new(node),
        SHAPE,
        config,
        &script(2, 100, Source::Impulse(100), Source::Silence),
    );
    assert_near(
        out[100],
        coefficient(3_600.0, 8_000.0),
        1e-9,
        "the coefficient",
    );
}

/// The output of a mono phaser over noise with `controls` on its control inputs, its cells at
/// `rate`, `depth` and `feedback`.
fn modulated(rate: f64, depth: f64, feedback: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = phaser::<f64>(4, SweepRange::DEFAULT, rate, depth, feedback);
    let mut step = InputBlock::new(480, Source::Noise(0.5), Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 24])
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    // The rate adds octaves, the depth and the feedback add. After the ramps the stream is that of
    // the cell at the summed value.
    let cases: [(&str, usize, Source, [f64; 3]); 3] = [
        ("rate", 0, Source::Constant(1.0), [5.0, 0.25, 0.2]),
        ("depth", 1, Source::Constant(0.5), [2.5, 0.75, 0.2]),
        ("feedback", 2, Source::Constant(0.3), [2.5, 0.25, 0.5]),
    ];
    for (name, input, offset, [rate, depth, feedback]) in cases {
        let by_input = modulated(2.5, 0.25, 0.2, &[(input, offset)]);
        let by_cell = modulated(rate, depth, feedback, &[]);
        assert_same_after(&by_input, &by_cell, 4_000, 1e-9, name);
    }
}

#[test]
fn a_depth_and_a_feedback_past_their_largest_read_as_the_largest() {
    let deep = modulated(2.5, 0.5, 0.5, &[(1, Source::Constant(3.0))]);
    let full = modulated(2.5, 1.0, 0.5, &[]);
    assert_same_after(&deep, &full, 4_000, 1e-9, "depth");
    // From a cell at the largest feedback an input that asks for more changes nothing, bit for bit.
    let loud = modulated(2.5, 0.5, 0.99, &[(2, Source::Constant(3.0))]);
    let largest = modulated(2.5, 0.5, 0.99, &[]);
    assert!(
        loud.iter()
            .zip(&largest)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "feedback"
    );
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let plain = modulated(2.5, 0.5, 0.5, &[]);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for input in 0..3 {
            let bent = modulated(2.5, 0.5, 0.5, &[(input, Source::Constant(bad))]);
            let at = plain
                .iter()
                .zip(&bent)
                .position(|(a, b)| a.to_bits() != b.to_bits());
            assert_eq!(at, None, "{bad} on input {input}");
        }
    }
}

#[test]
fn a_depth_written_to_the_cell_moves_the_sweep_from_the_next_block() {
    // The depth moves from 0 to 1 at block 8 of 64 frames; an impulse at the crest of a 20 Hz sweep
    // (frame 600 of 2400) after the ramp has the coefficient of the top of the range.
    let (node, controls) = phaser::<f64>(1, SweepRange::DEFAULT, 20.0, 0.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 8 {
            controls.depth.store(Normalized::new(1.0).unwrap());
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(40, 64, Source::Impulse(600), Source::Silence),
    );
    assert_near(
        out[600],
        coefficient(4_000.0, RATE),
        1e-9,
        "the coefficient",
    );
}

#[test]
fn the_phaser_is_aimed_at_the_frames_that_are_multiples_of_16_at_the_value_of_the_first_frame() {
    // The rate input steps from 0 to +1 octave at frame 40, inside the stretch 32..48 whose first
    // frame still reads 0: the phaser moves to 10 Hz at frame 48.
    let signal = Source::Noise(0.5);
    let step = InputBlock::new(128, signal, Source::Silence).with_control(0, Source::Step(40));
    let (node, _) = phaser::<f64>(4, SweepRange::DEFAULT, 5.0, 0.5, 0.5);
    let got = played_unwired(node, SHAPE, &[step]);

    let layout = PhaserLayout::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        stages(4),
        SweepRange::DEFAULT,
        Samples::new(16),
    )
    .unwrap();
    let controls = DesignControls {
        rate: Hz::new(5.0),
        depth: Normalized::new(0.5).unwrap(),
        feedback: Feedback::new(0.5).unwrap(),
    };
    let mut bare = Design::<f64>::new(&layout, &controls);
    let input: Vec<f64> = (0..128).map(|n| signal.sample_at(0, 0, n)).collect();
    let mut want = vec![0.0; 128];
    for (range, hz) in [(0..48, 5.0), (48..128, 10.0)] {
        bare.retarget(&DesignControls {
            rate: Hz::new(hz),
            ..controls
        });
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        bare.process(&mut block).unwrap();
    }
    assert_eq!(
        got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
    );
}

#[test]
fn the_ports_are_the_signal_then_the_rate_input_then_the_depth_input_then_the_feedback_input() {
    let (mut node, _) = Phaser::<f32>::new(ChannelMap::STEREO, stages(4), SweepRange::DEFAULT);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(
        maps,
        [
            ChannelMap::STEREO,
            ChannelMap::MONO,
            ChannelMap::MONO,
            ChannelMap::MONO
        ]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

/// A phaser whose cells move before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Phaser::<F>::new(map, stages(4), SweepRange::DEFAULT);
    Instance::new(node).with_tweak(move |block| {
        controls.rate.store(Hz::new(0.5 + (block % 4) as f64));
        controls
            .depth
            .store(Normalized::new(0.2 * (1 + block % 5) as f64).unwrap());
        controls
            .feedback
            .store(Feedback::new(0.15 * (block % 6) as f64).unwrap());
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
fn the_phaser_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_phaser_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_phaser_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_phaser_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_phaser_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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

/// The bound on the difference of the f32 and f64 output over noise of amplitude 0.5 with the
/// feedback at most 0.75 while the cells move: the chain is lossless, so the output stays of the
/// order of the input over `1 / (1 - 0.75)`.
const WIDTH_BOUND: f64 = 1e-4;

#[test]
fn the_two_widths_play_the_same_phaser_stream() {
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
fn a_phaser_is_skipped_once_its_chains_have_rung_out_and_honouring_it_gives_the_same_bits() {
    // A rate of 1 Hz and feedback 0.5 over a stereo phaser with its channels a quarter cycle apart:
    // a node that was skipped and not moved on would play the second sound at the wrong phase. The
    // depth and the feedback move in the middle of a silence.
    let summary = idle_is_honest(
        || {
            let (node, controls) =
                Phaser::<f32>::new(ChannelMap::STEREO, stages(4), SweepRange::DEFAULT);
            let node = node.with_spread(Phase::new(0.25).unwrap());
            controls.rate.store(Hz::new(1.0));
            controls.depth.store(Normalized::new(0.8).unwrap());
            controls.feedback.store(Feedback::new(0.5).unwrap());
            Instance::new(node).with_tweak_at(9600, move || {
                controls.depth.store(Normalized::new(0.4).unwrap());
                controls.feedback.store(Feedback::new(0.3).unwrap());
            })
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 400),
    )
    .unwrap();
    assert!(
        summary.skipped > 400,
        "skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_phaser_reports_idle_when_the_dsps_tail_to_the_floor_has_run() {
    // The node reports once the silence covers the dsp's tail to 120 dB, which the chains reach
    // long before they are exactly at rest.
    let layout = PhaserLayout::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        stages(4),
        SweepRange::DEFAULT,
        Samples::new(16),
    )
    .unwrap();
    let controls = DesignControls {
        rate: Hz::new(1.0),
        depth: Normalized::new(0.8).unwrap(),
        feedback: Feedback::new(0.5).unwrap(),
    };
    let mut bare = Design::<f64>::new(&layout, &controls);
    let Tail::Finite(tail) = bare.tail(Db::new(-120.0)) else {
        panic!("the phaser's tail is not finite");
    };
    let rest = frames_to_rest(
        &mut bare,
        ChannelCount::MONO,
        ChannelCount::MONO,
        |runner, block| runner.process(block).unwrap(),
        Design::is_at_rest,
        500_000,
    );
    assert!(
        tail.get() < rest,
        "{} frames of tail, {rest} to rest",
        tail.get()
    );
    let (node, _) = phaser::<f64>(4, SweepRange::DEFAULT, 1.0, 0.8, 0.5);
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
        "{} blocks skipped, want {want} (tail {} frames, at rest after {rest})",
        rendered.skipped,
        tail.get()
    );
}

#[test]
fn a_phaser_first_called_mid_stream_sweeps_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(phaser::<f64>(4, SweepRange::DEFAULT, 1.0, 0.8, 0.5).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
