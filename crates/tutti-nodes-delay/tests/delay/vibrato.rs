//! The vibrato: where the delay reads for a stated swing, the controls and their ranges, the control
//! inputs frame by frame, idle and the checks every node passes.

use crate::support::{
    RATE, assert_near, assert_same_after, assert_same_bits, played, played_unwired, script, seconds,
};
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_delay::{Vibrato, VibratoControls};
use tutti_units::{Cents, Hz, SampleRate, Samples, Seconds};

/// One signal input and the centre, swing and rate control inputs.
const SHAPE: Shape = Shape::new(1, 3);

/// The swing that makes the delay move `depth` frames either side of its centre at `rate`: the
/// depth is `(2^(swing / 1200) - 1) / (2 pi rate)` seconds, so the swing is its inverse.
fn swing_for(depth: f64, rate: f64) -> Cents {
    let rise = 1.0 + std::f64::consts::TAU * rate * depth / RATE;
    Cents::new(1_200.0 * rise.log2())
}

/// A mono vibrato at `centre` frames, `swing` and `rate`, and its cells.
fn vibrato<F: Float>(centre: f64, swing: Cents, rate: f64) -> (Vibrato<F>, VibratoControls) {
    Vibrato::new(ChannelMap::MONO, seconds(centre), swing, Hz::new(rate))
}

#[test]
fn a_vibrato_reads_at_the_centre_plus_the_depth_of_its_swing_times_the_sine_of_the_frame() {
    // A swing that moves the delay 8 frames either side of 20 at 20 Hz, a period of 2400 frames:
    // the delay is 28 frames at frame 600 and 12 at frame 1800.
    let output_for = |enters: u64| {
        let (node, _) = vibrato::<f64>(20.0, swing_for(8.0, 20.0), 20.0);
        played_unwired(
            node,
            SHAPE,
            &script(12, 400, Source::Impulse(enters), Source::Silence),
        )
    };
    assert_near(
        output_for(600 - 28)[600],
        1.0,
        1e-9,
        "the impulse at the crest",
    );
    assert_near(
        output_for(1_800 - 12)[1_800],
        1.0,
        1e-9,
        "the impulse at the trough",
    );
}

#[test]
fn a_swing_of_zero_or_a_rate_of_zero_is_a_plain_delay_at_the_centre() {
    for (swing, rate) in [(0.0, 5.0), (100.0, 0.0)] {
        let (node, _) = vibrato::<f64>(20.0, Cents::new(swing), rate);
        let out = played_unwired(
            node,
            SHAPE,
            &script(8, 64, Source::Impulse(37), Source::Silence),
        );
        assert_near(out[37 + 20], 1.0, 1e-12, "the impulse at the centre");
        let elsewhere = out
            .iter()
            .enumerate()
            .filter(|&(at, _)| at != 37 + 20)
            .fold(0.0f64, |peak, (_, y)| peak.max(y.abs()));
        assert!(elsewhere < 1e-12, "{swing} cents at {rate} Hz: {elsewhere}");
    }
}

/// The output of a mono vibrato over noise with `controls` on its control inputs.
fn modulated(centre: f64, swing: f64, rate: f64, controls: &[(usize, Source)]) -> Vec<f64> {
    modulated_over(Source::Noise(0.5), [centre, swing, rate], controls)
}

/// As [`modulated`], over `signal`, at the centre, swing and rate `cells`.
fn modulated_over(signal: Source, cells: [f64; 3], controls: &[(usize, Source)]) -> Vec<f64> {
    let [centre, swing, rate] = cells;
    let (node, _) = vibrato::<f64>(centre, Cents::new(swing), rate);
    let mut step = InputBlock::new(480, signal, Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 24])
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    // After the delay has glided the stream is that of the cell at the summed value: the centre adds
    // seconds, the swing adds cents, the rate adds octaves.
    let cases: [(&str, usize, Source, [f64; 3]); 3] = [
        (
            "centre",
            0,
            Source::Constant(10.0 / RATE),
            [30.0, 50.0, 5.0],
        ),
        ("swing", 1, Source::Constant(25.0), [20.0, 75.0, 5.0]),
        ("rate", 2, Source::Constant(1.0), [20.0, 50.0, 10.0]),
    ];
    for (name, input, offset, [centre, swing, rate]) in cases {
        let by_input = modulated(20.0, 50.0, 5.0, &[(input, offset)]);
        let by_cell = modulated(centre, swing, rate, &[]);
        assert_same_after(&by_input, &by_cell, 4_000, 1e-9, name);
    }
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let plain = modulated(20.0, 50.0, 5.0, &[]);
    for bad in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for input in 0..3 {
            let bent = modulated(20.0, 50.0, 5.0, &[(input, Source::Constant(bad))]);
            let at = plain
                .iter()
                .zip(&bent)
                .position(|(a, b)| a.to_bits() != b.to_bits());
            assert_eq!(at, None, "{bad} on input {input}");
        }
    }
}

/// A sine slow enough that the cubic read between two frames is within 1e-7 of it.
const SLOW: f64 = 0.001;

/// The frames from 600 of `out` are [`SLOW`] read at `delay(n)` frames before frame `n`.
fn assert_reads_delayed(out: &[f64], delay: impl Fn(usize) -> f64) {
    for (n, &y) in out.iter().enumerate().skip(600) {
        let want = (std::f64::consts::TAU * SLOW * (n as f64 - delay(n))).sin();
        assert_near(y, want, 1e-6, &format!("frame {n}"));
    }
}

/// What the control input `input` reads at frame `n` of a script.
fn control_sample(source: Source, input: usize, n: usize) -> f64 {
    source.sample_at(SHAPE.signals + input, 0, n as u64)
}

/// The frames the delay moves either side of its centre at `swing` cents and `rate` Hz.
fn depth_of(swing: f64, rate: f64) -> f64 {
    ((swing / 1_200.0).exp2() - 1.0) / (std::f64::consts::TAU * rate) * RATE
}

#[test]
fn a_swing_input_moves_the_depth_frame_by_frame() {
    // Noise of up to 40 cents either way on a swing of 50 cents at 20 Hz around 300 frames.
    let noise = Source::Noise(40.0);
    let out = modulated_over(Source::Sine(SLOW), [300.0, 50.0, 20.0], &[(1, noise)]);
    assert_reads_delayed(&out, |n| {
        let phase = std::f64::consts::TAU * 20.0 * n as f64 / RATE;
        300.0 + depth_of(50.0 + control_sample(noise, 1, n), 20.0) * phase.sin()
    });
}

#[test]
fn a_centre_input_moves_the_read_of_a_vibrato_frame_by_frame() {
    let noise = Source::Noise(30.0 / RATE);
    let out = modulated_over(Source::Sine(SLOW), [100.0, 0.0, 5.0], &[(0, noise)]);
    assert_reads_delayed(&out, |n| 100.0 + control_sample(noise, 0, n) * RATE);
}

#[test]
fn a_rate_input_keeps_the_swing_and_moves_the_phase_frame_by_frame() {
    // Noise of an octave either way on a rate of 20 Hz: the depth of a frame is the one the swing
    // has at the rate of that frame, and the phase is the sum of the steps before it.
    let noise = Source::Noise(1.0);
    let out = modulated_over(Source::Sine(SLOW), [300.0, 50.0, 20.0], &[(2, noise)]);
    let rate = |n: usize| 20.0 * control_sample(noise, 2, n).exp2();
    let mut phases = vec![0.0; out.len()];
    for n in 1..out.len() {
        phases[n] = phases[n - 1] + rate(n - 1) / RATE;
    }
    assert_reads_delayed(&out, |n| {
        300.0 + depth_of(50.0, rate(n)) * (std::f64::consts::TAU * phases[n]).sin()
    });
}

#[test]
fn a_swing_written_under_a_wired_input_still_glides() {
    // A centre input of 20 frames stays on while the centre cell is written from 100 to 200 frames
    // at frame 640: the read moves at an eighth of a frame per frame, from 120 frames to 220.
    let (node, controls) = vibrato::<f64>(100.0, Cents::new(0.0), 5.0);
    let instance = Instance::new(node).with_tweak_at(640, move || {
        controls.centre.store(seconds(200.0));
    });
    let step = InputBlock::new(64, Source::Sine(SLOW), Source::Silence)
        .with_control(0, Source::Constant(20.0 / RATE));
    let out = played(instance, SHAPE, &vec![step; 32]);
    assert_reads_delayed(&out, |n| {
        120.0 + ((n as f64 - 639.0) / 8.0).clamp(0.0, 100.0)
    });
}

#[test]
fn audio_rate_vibrato_inputs_give_the_same_bits_in_blocks_of_1_17_64_and_512_frames() {
    let play = |block: usize| {
        let (node, _) = vibrato::<f64>(300.0, Cents::new(50.0), 5.0);
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(20.0 / RATE))
            .with_control(1, Source::Noise(40.0))
            .with_control(2, Source::Noise(1.0));
        played_unwired(node, SHAPE, &vec![step; 8_704 / block])
    };
    let whole = play(512);
    for block in [1, 17, 64] {
        assert_same_bits(&play(block), &whole, &format!("blocks of {block} frames"));
    }
}

#[test]
fn a_vibrato_skipped_between_audio_rate_inputs_gives_the_bits_of_one_that_runs_the_silence() {
    let wired = |signal| {
        InputBlock::new(64, signal, Source::Silence)
            .with_control(1, Source::Noise(40.0))
            .with_control(2, Source::Noise(1.0))
    };
    let mut script = vec![wired(Source::Noise(0.5)); 5];
    script.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        401
    ]);
    script.extend(vec![wired(Source::Noise(0.5)); 5]);
    let summary = idle_is_honest(
        || Instance::new(vibrato::<f32>(300.0, Cents::new(50.0), 5.0).0),
        SHAPE,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(summary.skipped > 300, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_rate_outside_its_range_reads_as_the_nearest_end() {
    let same = |a: &[f64], b: &[f64], what: &str| {
        assert!(
            a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()),
            "{what}: the streams differ"
        );
    };
    same(
        &modulated(20.0, 50.0, 100.0, &[]),
        &modulated(20.0, 50.0, 20.0, &[]),
        "above 20 Hz",
    );
    same(
        &modulated(20.0, 50.0, -3.0, &[]),
        &modulated(20.0, 50.0, 0.0, &[]),
        "below 0 Hz",
    );
}

#[test]
fn a_swing_above_the_largest_reads_as_the_largest() {
    let same = modulated(20.0, 5_000.0, 5.0, &[]);
    let largest = modulated(20.0, 100.0, 5.0, &[]);
    assert!(
        same.iter()
            .zip(&largest)
            .all(|(x, y)| x.to_bits() == y.to_bits()),
        "the streams differ"
    );
}

#[test]
fn a_centre_written_to_the_cell_moves_the_delay_from_the_next_block() {
    // From 100 to 200 frames at block 32 of 64 frames; the glide takes 800 frames, so an impulse
    // long after it leaves 200 frames later (the centre is clamped to 30 ms, 1440 frames).
    let (node, controls) = vibrato::<f64>(100.0, Cents::new(0.001), 5.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 32 {
            controls.centre.store(seconds(200.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(96, 64, Source::Impulse(5_000), Source::Silence),
    );
    assert_near(out[5_200], 1.0, 1e-5, "the impulse at the written centre");
}

#[test]
fn the_ports_are_the_signal_then_the_three_control_inputs_then_the_output() {
    let (mut node, _) = Vibrato::<f32>::new(
        ChannelMap::STEREO,
        Seconds::new(0.002),
        Cents::new(50.0),
        Hz::new(5.0),
    );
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

/// A vibrato whose cells move before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) =
        Vibrato::<F>::new(map, Seconds::new(0.002), Cents::new(50.0), Hz::new(5.0));
    Instance::new(node).with_tweak(move |block| {
        controls
            .centre
            .store(Seconds::new(0.002 * (1 + block % 7) as f64));
        controls
            .swing
            .store(Cents::new(10.0 * (1 + block % 5) as f64));
        controls.rate.store(Hz::new(1.0 + (block % 4) as f64));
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
fn the_vibrato_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_vibrato_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_vibrato_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_vibrato_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_vibrato_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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
fn the_two_widths_play_the_same_vibrato_stream() {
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
fn a_vibrato_is_skipped_once_its_line_is_clear_and_honouring_it_gives_the_same_bits() {
    // A swing of 50 cents at 5 Hz: a node that was skipped and not moved on would play the second
    // sound at the wrong phase. The centre moves in the middle of a silence.
    let summary = idle_is_honest(
        || {
            let (node, controls) = vibrato::<f32>(20.0, Cents::new(50.0), 5.0);
            Instance::new(node).with_tweak_at(9600, move || {
                controls.centre.store(seconds(30.0));
                controls.swing.store(Cents::new(20.0));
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

#[test]
fn a_centre_above_the_largest_reads_as_30_ms() {
    // The centre ranges over 0..=30 ms, 1440 frames, so that the sweep stays inside the 50 ms line.
    let (node, _) = Vibrato::<f64>::new(
        ChannelMap::MONO,
        Seconds::new(1.0),
        Cents::new(0.001),
        Hz::new(5.0),
    );
    let out = played_unwired(
        node,
        SHAPE,
        &script(40, 64, Source::Impulse(0), Source::Silence),
    );
    assert_near(out[1_440], 1.0, 1e-5, "the impulse at the largest centre");
}

#[test]
fn a_vibrato_first_called_mid_stream_sweeps_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(vibrato::<f64>(96.0, Cents::new(50.0), 5.0).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
