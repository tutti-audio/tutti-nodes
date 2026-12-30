//! The chorus and the flanger: where a swept delay reads, the controls and their ranges, the
//! control inputs frame by frame, idle, the checks every node passes and the dsp swept delay as the
//! oracle of the grid and of the exact rest.

use crate::support::{
    RATE, assert_near, assert_same_after, assert_same_bits, channel, loudest, played,
    played_unwired, script, seconds,
};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_time_varying_delay::{
    ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep,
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
use tutti_nodes_delay::{SweptDelay, SweptDelayControls};
use tutti_units::{Db, Feedback, Hz, Phase, SampleRate, Samples, Seconds, Tail};

/// One signal input and the centre, depth, rate and feedback control inputs.
const SHAPE: Shape = Shape::new(1, 4);

/// The dsp delay over one block with no control input moving it.
fn process_still(delay: &mut ModulatedDelay<f64>, block: &mut Block<'_, f64>) {
    let zeros = vec![0.0; block.frames().get()];
    let still = Modulation {
        law: Offset::Linear,
        frames: &zeros,
    };
    let signals = ModulatedDelaySignals {
        centre: still,
        depth: still,
        rate: still,
        feedback: still,
    };
    delay.process(signals, block).unwrap();
}

/// The sweep of `centre` and `depth` frames at `rate` Hz and `feedback`.
fn sweep(centre: f64, depth: f64, rate: f64, feedback: f64) -> Sweep {
    Sweep {
        centre: seconds(centre),
        depth: seconds(depth),
        rate: Hz::new(rate),
        feedback: Feedback::new(feedback).unwrap(),
    }
}

/// A swept delay of a line of 10 ms (480 frames), its channels `spread` cycles apart.
fn swept<F: Float>(
    map: ChannelMap,
    sweep: Sweep,
    spread: f64,
) -> (SweptDelay<F>, SweptDelayControls) {
    SweptDelay::new(
        map,
        DelayTime::new(Seconds::new(0.01)).unwrap(),
        sweep,
        Phase::new(spread).unwrap(),
    )
}

/// The output of a mono swept delay of `sweep` over `blocks` blocks of `block` frames of `signal`.
fn mono_output(sweep: Sweep, signal: Source, block: usize, blocks: usize) -> Vec<f64> {
    let (node, _) = swept::<f64>(ChannelMap::MONO, sweep, 0.0);
    played_unwired(node, SHAPE, &script(blocks, block, signal, Source::Silence))
}

#[test]
fn a_swept_delay_reads_at_the_centre_plus_the_depth_times_the_sine_of_the_frame() {
    // A line of 20 frames swept by 8 frames at 20 Hz, a period of 2400 frames: the sine is +1 at
    // frame 600 and -1 at frame 1800, so the delay is 28 and 12 frames there. An impulse that
    // enters at 600 - 28 leaves at frame 600, and one that enters at 1800 - 12 leaves at frame 1800.
    let output_for = |enters: u64| {
        mono_output(
            sweep(20.0, 8.0, 20.0, 0.0),
            Source::Impulse(enters),
            400,
            12,
        )
    };
    assert_near(
        output_for(600 - 28)[600],
        1.0,
        1e-9,
        "the impulse at the crest of the sweep",
    );
    assert_near(
        output_for(1_800 - 12)[1_800],
        1.0,
        1e-9,
        "the impulse at the trough of the sweep",
    );
}

#[test]
fn the_second_channel_of_a_quarter_cycle_spread_is_a_quarter_cycle_ahead() {
    // Channel 1 sweeps `20 + 8 sin(2 pi (20 n / 48000 + 1 / 4))`, a cosine: the trough is at frame
    // 1200, where the delay is 12 frames. An impulse that enters at 1200 - 12 leaves channel 1 at
    // 1200.
    let (node, _) = swept::<f64>(ChannelMap::STEREO, sweep(20.0, 8.0, 20.0, 0.0), 0.25);
    let out = played_unwired(
        node,
        SHAPE,
        &script(12, 400, Source::Impulse(1_200 - 12), Source::Silence),
    );
    assert_near(
        channel(&out, 400, 2, 1)[1_200],
        1.0,
        1e-9,
        "channel 1 at its trough",
    );
}

#[test]
fn echo_k_of_a_swept_delay_has_amplitude_feedback_to_the_k() {
    let out = mono_output(sweep(100.0, 0.0, 1.0, 0.5), Source::Impulse(0), 64, 16);
    for k in 0..8 {
        assert_near(
            out[(k + 1) * 100],
            0.5f64.powi(k as i32),
            1e-9,
            &format!("echo {k}"),
        );
    }
}

#[test]
fn the_line_is_the_longest_the_node_was_built_with() {
    // A centre of one second, past the line of every swept delay, reads as its end.
    let leaves = |node: SweptDelay<f64>| {
        let out = played_unwired(
            node,
            SHAPE,
            &script(100, 64, Source::Impulse(0), Source::Silence),
        );
        loudest(&out)
    };
    let (chorus, controls) = SweptDelay::<f64>::chorus(ChannelMap::MONO);
    controls.centre.store(Seconds::new(1.0));
    controls.depth.store(Seconds::ZERO);
    assert_eq!(leaves(chorus), 2_400, "a chorus holds 50 ms");
    let (flanger, controls) = SweptDelay::<f64>::flanger(ChannelMap::MONO);
    controls.centre.store(Seconds::new(1.0));
    controls.depth.store(Seconds::ZERO);
    assert_eq!(leaves(flanger), 480, "a flanger holds 10 ms");
}

#[test]
fn the_chorus_and_the_flanger_start_at_the_dsp_presets() {
    for (node, preset) in [
        (SweptDelay::<f32>::chorus(ChannelMap::MONO), Sweep::CHORUS),
        (SweptDelay::<f32>::flanger(ChannelMap::MONO), Sweep::FLANGER),
    ] {
        let (_, controls) = node;
        assert_eq!(controls.centre.load(), preset.centre);
        assert_eq!(controls.depth.load(), preset.depth);
        assert_eq!(controls.rate.load(), preset.rate);
        assert_eq!(controls.feedback.load(), preset.feedback);
    }
}

/// The output of a mono swept delay at `base` over noise with `controls` on its control inputs.
fn modulated(base: Sweep, controls: &[(usize, Source)]) -> Vec<f64> {
    modulated_over(base, Source::Noise(0.5), controls)
}

/// As [`modulated`], over `signal`.
fn modulated_over(base: Sweep, signal: Source, controls: &[(usize, Source)]) -> Vec<f64> {
    let (node, _) = swept::<f64>(ChannelMap::MONO, base, 0.0);
    let mut step = InputBlock::new(480, signal, Source::Silence);
    for &(input, source) in controls {
        step = step.with_control(input, source);
    }
    played_unwired(node, SHAPE, &vec![step; 24])
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    // After the delay has glided and the loop has died away the stream is that of the cell at the
    // summed value: centre and depth add seconds, the rate adds octaves, the feedback adds.
    let base = sweep(20.0, 4.0, 5.0, 0.2);
    let cases: [(&str, usize, Source, Sweep); 4] = [
        (
            "centre",
            0,
            Source::Constant(10.0 / RATE),
            sweep(30.0, 4.0, 5.0, 0.2),
        ),
        (
            "depth",
            1,
            Source::Constant(4.0 / RATE),
            sweep(20.0, 8.0, 5.0, 0.2),
        ),
        (
            "rate",
            2,
            Source::Constant(1.0),
            sweep(20.0, 4.0, 10.0, 0.2),
        ),
        (
            "feedback",
            3,
            Source::Constant(0.3),
            sweep(20.0, 4.0, 5.0, 0.5),
        ),
    ];
    for (name, input, offset, moved) in cases {
        let by_input = modulated(base, &[(input, offset)]);
        let by_cell = modulated(moved, &[]);
        assert_same_after(&by_input, &by_cell, 8_000, 1e-9, name);
    }
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let base = sweep(20.0, 8.0, 20.0, 0.4);
    let plain = modulated(base, &[]);
    for bad in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let bent: Vec<_> = (0..4)
            .map(|input| modulated(base, &[(input, Source::Constant(bad))]))
            .collect();
        for (input, bent) in bent.iter().enumerate() {
            let at = plain
                .iter()
                .zip(bent)
                .position(|(a, b)| a.to_bits() != b.to_bits());
            assert_eq!(at, None, "{bad} on input {input}");
        }
    }
}

#[test]
fn a_centre_written_to_the_cell_moves_the_delay_from_the_next_block() {
    // The cell moves from 100 to 200 frames at block 32 of 64 frames; the glide of 100 frames takes
    // 800, so an impulse long after it leaves 200 frames later.
    let (node, controls) = swept::<f64>(ChannelMap::MONO, sweep(100.0, 0.0, 1.0, 0.0), 0.0);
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
    assert_near(out[5_200], 1.0, 1e-9, "the impulse at the written centre");
}

#[test]
fn a_cell_written_inside_a_stretch_is_aimed_at_the_next_grid_point() {
    // The depth cell is written at frame 40, inside the stretch 32..48: the swept delay moves to it
    // at frame 48.
    let signal = Source::Noise(0.5);
    let base = sweep(10.0, 0.0, 20.0, 0.3);
    let (node, controls) = swept::<f64>(ChannelMap::MONO, base, 0.0);
    let instance = Instance::new(node).with_tweak_at(40, move || {
        controls.depth.store(Seconds::new(0.01));
    });
    let got = played(
        instance,
        SHAPE,
        &[InputBlock::new(128, signal, Source::Silence)],
    );

    let mut bare = bare_swept(&base);
    let input: Vec<f64> = (0..128).map(|n| signal.sample_at(0, 0, n)).collect();
    let mut want = vec![0.0; 128];
    for (range, depth) in [(0..48, 0.0), (48..128, 0.01)] {
        bare.retarget(&Sweep {
            depth: Seconds::new(depth),
            ..base
        });
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        process_still(&mut bare, &mut block);
    }
    assert_eq!(
        got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
    );
}

/// The sine of [`SLOW`] cycles a frame read `delay` frames before frame `n`.
fn delayed_sine(n: usize, delay: f64) -> f64 {
    (std::f64::consts::TAU * SLOW * (n as f64 - delay)).sin()
}

/// A sine slow enough that the cubic read between two frames is within 1e-7 of it.
const SLOW: f64 = 0.001;

/// The frames from `from` of `out` are [`SLOW`] read at `delay(n)` frames before frame `n`.
fn assert_reads_delayed(out: &[f64], from: usize, delay: impl Fn(usize) -> f64) {
    for (n, &y) in out.iter().enumerate().skip(from) {
        assert_near(y, delayed_sine(n, delay(n)), 1e-6, &format!("frame {n}"));
    }
}

/// What the control input `input` reads at frame `n` of a script.
fn control_sample(source: Source, input: usize, n: usize) -> f64 {
    source.sample_at(SHAPE.signals + input, 0, n as u64)
}

#[test]
fn a_centre_input_moves_the_read_frame_by_frame() {
    // Noise of up to 30 frames on the centre, around a centre of 100 frames with no depth.
    let noise = Source::Noise(30.0 / RATE);
    let out = modulated_over(
        sweep(100.0, 0.0, 20.0, 0.0),
        Source::Sine(SLOW),
        &[(0, noise)],
    );
    assert_reads_delayed(&out, 200, |n| 100.0 + control_sample(noise, 0, n) * RATE);
}

#[test]
fn a_depth_input_moves_the_read_frame_by_frame() {
    // The depth cell is 0, so the depth of a frame is the input where it is above 0 and nothing
    // where it is below, around 100 frames at 20 Hz.
    let noise = Source::Noise(30.0 / RATE);
    let out = modulated_over(
        sweep(100.0, 0.0, 20.0, 0.0),
        Source::Sine(SLOW),
        &[(1, noise)],
    );
    assert_reads_delayed(&out, 200, |n| {
        let depth = (control_sample(noise, 1, n) * RATE).max(0.0);
        100.0 + depth * (std::f64::consts::TAU * 20.0 * n as f64 / RATE).sin()
    });
}

#[test]
fn a_rate_input_moves_the_phase_frame_by_frame() {
    // Noise of an octave either way on the rate: the phase at a frame is the sum of the steps of
    // the frames before it.
    let noise = Source::Noise(1.0);
    let out = modulated_over(
        sweep(100.0, 30.0, 20.0, 0.0),
        Source::Sine(SLOW),
        &[(2, noise)],
    );
    let mut phases = vec![0.0; out.len()];
    for n in 1..out.len() {
        phases[n] = phases[n - 1] + 20.0 * control_sample(noise, 2, n - 1).exp2() / RATE;
    }
    assert_reads_delayed(&out, 200, |n| {
        100.0 + 30.0 * (std::f64::consts::TAU * phases[n]).sin()
    });
}

#[test]
fn a_feedback_input_is_taken_at_the_frame_it_moves() {
    // An impulse at frame 0 and a delay of 100 frames: its first echo leaves at frame 100 and is
    // pushed back at the feedback of that frame, so an input that steps at frame 100 gives an echo
    // at frame 200 and one that steps at frame 101 gives none.
    let echo = |from: u64| {
        let (node, _) = swept::<f64>(ChannelMap::MONO, sweep(100.0, 0.0, 1.0, 0.0), 0.0);
        let step = InputBlock::new(256, Source::Impulse(0), Source::Silence)
            .with_control(3, Source::Step(from));
        played_unwired(node, SHAPE, &[step])
    };
    // A step is 1, which the feedback takes as its greatest, 0.99.
    assert_near(
        echo(100)[200],
        0.99,
        1e-9,
        "a step at the frame of the push",
    );
    assert_near(echo(101)[200], 0.0, 1e-12, "a step a frame after it");
    assert_near(echo(101)[100], 1.0, 1e-9, "the first echo");
}

#[test]
fn a_cell_written_under_a_wired_input_still_glides() {
    // A centre input of 20 frames stays on while the centre cell is written from 100 to 200 frames
    // at frame 640: the read moves at an eighth of a frame per frame, from 120 frames to 220.
    let (node, controls) = swept::<f64>(ChannelMap::MONO, sweep(100.0, 0.0, 1.0, 0.0), 0.0);
    let instance = Instance::new(node).with_tweak_at(640, move || {
        controls.centre.store(seconds(200.0));
    });
    let step = InputBlock::new(64, Source::Sine(SLOW), Source::Silence)
        .with_control(0, Source::Constant(20.0 / RATE));
    let out = played(instance, SHAPE, &vec![step; 32]);
    assert_reads_delayed(&out, 200, |n| {
        120.0 + ((n as f64 - 639.0) / 8.0).clamp(0.0, 100.0)
    });
}

#[test]
fn audio_rate_inputs_give_the_same_bits_in_blocks_of_1_17_64_and_512_frames() {
    let play = |block: usize| {
        let (node, _) = swept::<f64>(ChannelMap::MONO, sweep(100.0, 30.0, 5.0, 0.4), 0.0);
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(20.0 / RATE))
            .with_control(1, Source::Noise(20.0 / RATE))
            .with_control(2, Source::Noise(1.0))
            .with_control(3, Source::Noise(0.3));
        played_unwired(node, SHAPE, &vec![step; 8_704 / block])
    };
    let whole = play(512);
    for block in [1, 17, 64] {
        assert_same_bits(&play(block), &whole, &format!("blocks of {block} frames"));
    }
}

#[test]
fn a_swept_delay_skipped_between_audio_rate_inputs_gives_the_bits_of_one_that_runs_the_silence() {
    let wired = |signal| {
        InputBlock::new(64, signal, Source::Silence)
            .with_control(0, Source::Noise(20.0 / RATE))
            .with_control(2, Source::Noise(1.0))
    };
    let mut script = vec![wired(Source::Noise(0.5)); 5];
    script.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        401
    ]);
    script.extend(vec![wired(Source::Noise(0.5)); 5]);
    let summary = idle_is_honest(
        || Instance::new(swept::<f32>(ChannelMap::STEREO, sweep(20.0, 8.0, 1.0, 0.5), 0.25).0),
        SHAPE,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(summary.skipped > 300, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_feedback_that_an_input_drove_past_0_8_reports_idle_only_once_the_line_is_at_rest() {
    // The cell is at 0.2, whose tail is short. The input adds 0.7 over the first block, so the line
    // carries what was fed round at 0.9, and until it is at rest the tail stays that feedback's,
    // longer than the way there: the node reports when the line says it is at rest, as the dsp's
    // own runner given the same offsets does.
    let base = sweep(20.0, 8.0, 1.0, 0.2);
    let Tail::Finite(cells) = bare_swept(&base).tail(Db::new(-120.0)) else {
        panic!("the tail of the cells is not finite");
    };
    let mut bare = bare_swept(&base);
    let mut frames = 0;
    let mut driven = 0;
    let rest = frames_to_rest(
        &mut bare,
        ChannelCount::MONO,
        ChannelCount::MONO,
        |runner, block| {
            let n = block.frames().get();
            let zeros = vec![0.0; n];
            let drive = vec![if frames < 64 { 0.7 } else { 0.0 }; n];
            let still = Modulation {
                law: Offset::Linear,
                frames: &zeros,
            };
            let signals = ModulatedDelaySignals {
                centre: still,
                depth: still,
                rate: still,
                feedback: Modulation {
                    law: Offset::Linear,
                    frames: &drive,
                },
            };
            runner.process(signals, block).unwrap();
            frames += n;
            if frames > 64 && !runner.is_at_rest() {
                let Tail::Finite(tail) = runner.tail(Db::new(-120.0)) else {
                    panic!("the tail after the drive is not finite");
                };
                assert!(
                    tail > cells,
                    "{tail:?} is no longer than the cells' {cells:?}"
                );
                driven = tail.get();
            }
        },
        ModulatedDelay::is_at_rest,
        200_000,
    );
    assert!(rest > 2 * cells.get(), "at rest after {rest} frames");
    assert!(driven > rest, "a tail of {driven}, at rest after {rest}");
    assert_eq!(bare.tail(Db::new(-120.0)), Tail::Finite(cells));

    let (node, _) = swept::<f64>(ChannelMap::MONO, base, 0.0);
    let silent = rest.div_ceil(64) + 100;
    let mut steps = vec![
        InputBlock::new(64, Source::Impulse(0), Source::Silence)
            .with_control(3, Source::Constant(0.7)),
    ];
    steps.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        silent
    ]);
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    let want = silent - rest.div_ceil(64) + 1;
    assert!(
        (want - 1..=want + 1).contains(&rendered.skipped),
        "{} blocks skipped, want {want} (at rest after {rest} frames)",
        rendered.skipped
    );
}

#[test]
fn the_ports_are_the_signal_then_the_four_control_inputs_then_the_output() {
    let (mut node, _) = SweptDelay::<f32>::chorus(ChannelMap::STEREO);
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

/// A swept delay whose cells move before every block, so a check also covers cells that change, in
/// blocks where the control inputs are silent and where they are not.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = SweptDelay::<F>::chorus(map);
    Instance::new(node).with_tweak(move |block| {
        controls
            .centre
            .store(Seconds::new(0.002 * (1 + block % 7) as f64));
        controls
            .depth
            .store(Seconds::new(0.0005 * (block % 5) as f64));
        controls.rate.store(Hz::new(0.5 + (block % 4) as f64));
        controls
            .feedback
            .store(Feedback::new(0.1 * (block % 6) as f64).unwrap());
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
fn the_swept_delay_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_swept_delay_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_swept_delay_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_swept_delay_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_swept_delay_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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
/// feedback at most 0.5 while the cells move.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_swept_stream() {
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
fn a_swept_delay_is_skipped_once_it_has_rung_out_and_honouring_it_gives_the_same_bits() {
    // Sound, 400 blocks of silence (a feedback of 0.5 rings out in a few), sound, silence. The
    // oscillator runs at 1 Hz with a quarter cycle between the channels, so a node that was skipped
    // and not moved on would play the second sound at the wrong phase. The cells move in the
    // middle of a silence.
    for map in [ChannelMap::MONO, ChannelMap::STEREO] {
        let summary = idle_is_honest(
            || {
                let (node, controls) = swept::<f32>(map, sweep(20.0, 8.0, 1.0, 0.5), 0.25);
                Instance::new(node).with_tweak_at(9600, move || {
                    controls.centre.store(seconds(30.0));
                    controls.depth.store(seconds(3.0));
                    controls.feedback.store(Feedback::new(0.3).unwrap());
                })
            },
            SHAPE,
            RenderConfig::default(),
            &sound_between_silences(64, 400),
        )
        .unwrap();
        assert!(
            summary.skipped > 600,
            "{map:?}: skipped in {} blocks",
            summary.skipped
        );
    }
}

#[test]
fn a_swept_delay_reports_idle_when_the_dsps_tail_to_the_floor_has_run() {
    // The node reports once the silence covers the dsp's tail to 120 dB: a tail to a shallower
    // floor reports sooner, and one counted to 60 dB and doubled differs from it.
    let base = sweep(20.0, 8.0, 1.0, 0.5);
    let layout = ModulatedDelayLayout::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        DelayTime::new(Seconds::new(0.01)).unwrap(),
        Samples::new(16),
    )
    .with_interpolation(InterpolationMode::CubicHermite);
    let Tail::Finite(tail) = ModulatedDelay::<f64>::new(&layout, &base).tail(Db::new(-120.0))
    else {
        panic!("the delay's tail is not finite");
    };
    let (node, _) = swept::<f64>(ChannelMap::MONO, base, 0.0);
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

#[test]
fn a_rate_above_the_highest_reads_as_the_highest() {
    // The rate ranges over 0..=20 Hz: a cell of 100 Hz sweeps as one of 20 Hz.
    let fast = modulated(sweep(20.0, 8.0, 100.0, 0.4), &[]);
    let highest = modulated(sweep(20.0, 8.0, 20.0, 0.4), &[]);
    assert!(
        fast.iter()
            .zip(&highest)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "the two streams differ"
    );
}

#[test]
fn a_delay_between_two_frames_is_read_with_a_cubic_hermite_spline() {
    // A delay of 20.5 frames with no sweep reads at the middle of a cell, where the Catmull-Rom
    // weights of the four frames around it are -1/16, 9/16, 9/16 and -1/16.
    let out = mono_output(sweep(20.5, 0.0, 1.0, 0.0), Source::Impulse(0), 64, 2);
    for (n, want) in [
        (19, -1.0 / 16.0),
        (20, 9.0 / 16.0),
        (21, 9.0 / 16.0),
        (22, -1.0 / 16.0),
    ] {
        assert_near(out[n], want, 1e-9, &format!("frame {n}"));
    }
}

/// A mono swept delay with the line of 10 ms the node's tests use, and the dsp's own, aimed at `base`.
fn bare_swept(base: &Sweep) -> ModulatedDelay<f64> {
    let layout = ModulatedDelayLayout::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        DelayTime::new(Seconds::new(0.01)).unwrap(),
        Samples::new(16),
    )
    .with_interpolation(InterpolationMode::CubicHermite);
    ModulatedDelay::new(&layout, base)
}

#[test]
fn a_flanger_at_a_feedback_of_0_95_reports_idle_at_its_lines_rest_before_its_tail() {
    // At 0.95 the dsp's tail is finite and very long, and the line is exactly at rest long before:
    // the node reports when the line says it is, which the dsp's own runner reaches `rest` frames
    // after the impulse. The report comes in the first block that ends at or after it, and the
    // blocks after it are skipped.
    let base = sweep(20.0, 8.0, 1.0, 0.95);
    let Tail::Finite(proven) = bare_swept(&base).tail(Db::new(-120.0)) else {
        panic!("the tail at 0.95 is not finite");
    };
    let mut bare = bare_swept(&base);
    let rest = frames_to_rest(
        &mut bare,
        ChannelCount::MONO,
        ChannelCount::MONO,
        process_still,
        ModulatedDelay::is_at_rest,
        200_000,
    );
    assert!(
        proven.get() > rest,
        "a tail of {proven:?}, at rest after {rest}"
    );
    let (node, _) = swept::<f64>(ChannelMap::MONO, base, 0.0);
    let silent = rest.div_ceil(64) + 100;
    let mut steps = vec![InputBlock::new(64, Source::Impulse(0), Source::Silence)];
    steps.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        silent
    ]);
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    let want = silent - rest.div_ceil(64) + 1;
    assert!(
        (want - 1..=want + 1).contains(&rendered.skipped),
        "{} blocks skipped, want {want} (at rest after {rest} frames)",
        rendered.skipped
    );
}

#[test]
fn a_flanger_at_a_feedback_of_0_95_is_skipped_through_its_silence_and_honouring_it_gives_the_same_bits()
 {
    // The sweep at 1 Hz with a quarter cycle between the channels and the cells moving in the
    // middle of a silence: the report is the line's own and the oscillator is moved on by `advance`.
    let summary = idle_is_honest(
        || {
            let (node, controls) =
                swept::<f32>(ChannelMap::STEREO, sweep(20.0, 8.0, 1.0, 0.95), 0.25);
            Instance::new(node).with_tweak_at(30_000, move || {
                controls.centre.store(seconds(30.0));
                controls.depth.store(seconds(3.0));
            })
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 1200),
    )
    .unwrap();
    assert!(
        summary.skipped > 1000,
        "skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_chorus_and_a_flanger_first_called_mid_stream_sweep_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(SweptDelay::<f64>::chorus(ChannelMap::STEREO).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
        first_call_equals_silence_before(
            || Instance::new(SweptDelay::<f32>::flanger(ChannelMap::MONO).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
