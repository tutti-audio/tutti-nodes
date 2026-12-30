//! The feedback delay: where the impulse and each echo appear and how loud they are, the controls
//! and their ranges, the checks every node passes and idle.

use crate::support::{RATE, assert_near, channel, loudest, played, played_unwired, script};
use std::f64::consts::TAU;
use tutti_buffers::{ChannelCount, ChannelMap, Float, MAX_CHANNELS, MaxBlock};
use tutti_dsp_delay_line::DelayTime;
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::assert_same_bits;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_delay::{DelayLayoutError, FeedbackDelay, FeedbackDelayControls};
use tutti_units::{Feedback, SampleRate, Samples, Seconds};

/// One signal input and the time and the feedback control inputs.
const SHAPE: Shape = Shape::new(1, 2);

/// A mono delay of up to `max` seconds at `frames` frames of delay and `feedback`, and its cells.
fn delay<F: Float>(
    max: f64,
    frames: f64,
    feedback: f64,
) -> (FeedbackDelay<F>, FeedbackDelayControls) {
    FeedbackDelay::new(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(max)).unwrap(),
        Seconds::new(frames / RATE),
        Feedback::new(feedback).unwrap(),
    )
    .expect("a delay")
}

/// The output of a mono delay over `blocks` blocks of 64 frames of `signal`.
fn mono_output(frames: f64, feedback: f64, signal: Source, blocks: usize) -> Vec<f64> {
    let (node, _) = delay::<f64>(2.0, frames, feedback);
    played_unwired(node, SHAPE, &script(blocks, 64, signal, Source::Silence))
}

#[test]
fn an_impulse_appears_at_exactly_the_delay_in_frames() {
    for frames in [1.0, 17.0, 480.0, 4_801.0] {
        let out = mono_output(frames, 0.0, Source::Impulse(37), 160);
        let at = 37 + frames as usize;
        assert_near(out[at], 1.0, 1e-12, &format!("the impulse at {at}"));
        for (n, y) in out.iter().enumerate() {
            if n != at {
                assert!(y.abs() < 1e-12, "{frames} frames: {y} at frame {n}");
            }
        }
    }
}

#[test]
fn each_channel_is_its_own_line() {
    // An impulse on the right channel only comes out of the right channel only, at the delay and at
    // each echo, and the left channel is exact silence.
    let (node, _) = FeedbackDelay::<f64>::new(
        ChannelMap::STEREO,
        DelayTime::new(Seconds::new(2.0)).unwrap(),
        Seconds::new(100.0 / RATE),
        Feedback::new(0.5).unwrap(),
    )
    .expect("a delay");
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(8, 64, Source::ImpulseOn(1, 37), Source::Silence),
    );
    let (left, right) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    assert!(left.iter().all(|&y| y == 0.0), "the left channel is silent");
    for k in 0..4 {
        let at = 37 + (k + 1) * 100;
        assert_near(
            right[at],
            0.5f64.powi(k as i32),
            1e-12,
            &format!("echo {k}"),
        );
    }
    let heard = right.iter().filter(|y| y.abs() > 1e-12).count();
    assert_eq!(heard, 4, "no sample but the echoes");
}

#[test]
fn echo_k_has_amplitude_feedback_to_the_k() {
    let (frames, feedback) = (100.0, 0.5);
    let out = mono_output(frames, feedback, Source::Impulse(0), 32);
    for k in 0..12 {
        let at = (k + 1) * frames as usize;
        assert_near(
            out[at],
            feedback.powi(k as i32),
            1e-12,
            &format!("echo {k} at {at}"),
        );
    }
    for (n, y) in out.iter().enumerate().take(12 * 100 + 1) {
        if n == 0 || n % 100 != 0 {
            assert!(y.abs() < 1e-12, "{y} at frame {n}");
        }
    }
}

#[test]
fn a_time_above_the_longest_reads_as_the_longest() {
    // A line of 0.1 s is 4800 frames at 48 kHz, and the cell asks for 5 s.
    let (node, _) = FeedbackDelay::<f64>::new(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(0.1)).unwrap(),
        Seconds::new(5.0),
        Feedback::NEUTRAL,
    )
    .expect("a delay");
    let out = played_unwired(
        node,
        SHAPE,
        &script(400, 64, Source::Impulse(0), Source::Silence),
    );
    assert_near(out[4_800], 1.0, 1e-12, "the impulse at the longest delay");
}

#[test]
fn a_time_input_adds_seconds_to_the_cell() {
    // 480 frames in the cell and +0.01 s (480 frames) on the input: 960 frames from the first
    // frame, since the input is added as it is and not ramped.
    let (node, _) = delay::<f64>(2.0, 480.0, 0.0);
    let step = InputBlock::new(64, Source::Impulse(0), Source::Silence)
        .with_control(0, Source::Constant(0.01));
    let out = played_unwired(node, SHAPE, &vec![step; 20]);
    assert_near(out[960], 1.0, 1e-9, "the impulse at the summed delay");
    assert_near(out[480], 0.0, 1e-9, "nothing at the cell's delay");
}

#[test]
fn a_time_input_moves_the_read_at_the_frame_it_moves() {
    // 100 frames in the cell; the input is 0 and from frame `at` on 1 s, 48000 frames. The impulse
    // of frame 1000 is read 100 frames later only while the input is still 0 there, and again
    // 48100 frames after it, when the line has it at the longer delay. Frame 1100 is inside a
    // stretch of the grid (1088 to 1104).
    for (at, heard_short) in [(1_101, true), (1_100, false)] {
        let (node, _) = delay::<f64>(2.0, 100.0, 0.0);
        let step = InputBlock::new(64, Source::Impulse(1_000), Source::Silence)
            .with_control(0, Source::Step(at));
        let out = played_unwired(node, SHAPE, &vec![step; 800]);
        let short = if heard_short { 1.0 } else { 0.0 };
        assert_near(
            out[1_100],
            short,
            1e-9,
            &format!("step at {at}: frame 1100"),
        );
        assert_near(
            out[49_100],
            1.0,
            1e-9,
            &format!("step at {at}: frame 49100"),
        );
    }
}

#[test]
fn a_sine_on_the_time_input_moves_the_read_frame_by_frame() {
    // The cell is 1.5 s, 72000 frames, and the input a sine of 1 s at 100 frames a cycle, so the
    // delay of frame n is d(n) = 72000 + 48000 sin(2 pi n / 100). The signal is a sine of 1000
    // frames a cycle and the line reads between two frames linearly, which is within
    // (2 pi / 1000)^2 / 8 = 4.9e-6 of the sine at n - d(n).
    let (node, _) = delay::<f64>(3.0, 72_000.0, 0.0);
    let step = InputBlock::new(64, Source::Sine(0.001), Source::Silence)
        .with_control(0, Source::Sine(0.01));
    let out = played_unwired(node, SHAPE, &vec![step; 2_100]);
    for (n, &y) in out.iter().enumerate().skip(130_000) {
        let delayed = n as f64 - (72_000.0 + 48_000.0 * (TAU * 0.01 * n as f64).sin());
        assert_near(
            y,
            (TAU * 0.001 * delayed).sin(),
            1e-5,
            &format!("frame {n}"),
        );
    }
}

#[test]
fn a_cell_written_under_a_wired_time_input_still_glides() {
    // 100 frames in the cell and +100 on the input. The cell moves to 200 at frame 2048, so the
    // delay is 200 + (n - 2048) / 8 from there, and the impulse of frame 2048 leaves at the frame
    // m where m - delay(m) = 2048: m = (2048 + 200 - 2048 / 8) / (7 / 8) = 2276.6. A jump of the
    // cell would give 2348.
    let (node, controls) = delay::<f64>(2.0, 100.0, 0.0);
    let instance = Instance::new(node).with_tweak_at(2_048, move || {
        controls.time.store(Seconds::new(200.0 / RATE))
    });
    let step = InputBlock::new(64, Source::Impulse(2_048), Source::Silence)
        .with_control(0, Source::Constant(100.0 / RATE));
    let out = played(instance, SHAPE, &vec![step; 64]);
    let at = loudest(&out);
    assert!(
        (2_276..=2_277).contains(&at),
        "the impulse left at frame {at}, not at 2276 or 2277"
    );
}

#[test]
fn control_inputs_of_zeros_and_of_nan_leave_the_echo_train_of_the_cells_to_the_bit() {
    // 100 frames and a feedback of 0.5: echo k is exactly 0.5^k at frame 100 (k + 1) and every
    // other frame is exactly 0, unwired, wired to zeros, and wired to NaN frames.
    let (frames, feedback) = (100usize, 0.5f64);
    let want: Vec<f64> = (0..1_024)
        .map(|n| {
            if n > 0 && n % frames == 0 {
                feedback.powi((n / frames - 1) as i32)
            } else {
                0.0
            }
        })
        .collect();
    for control in [
        Source::Silence,
        Source::Constant(0.0),
        Source::Constant(-0.0),
        Source::Constant(f64::NAN),
    ] {
        let (node, _) = delay::<f64>(2.0, frames as f64, feedback);
        let out = played(
            Instance::new(node),
            SHAPE,
            &script(16, 64, Source::Impulse(0), control),
        );
        assert_same_bits(&out, &want, &format!("{control:?}"));
    }
}

#[test]
fn a_feedback_input_adds_to_the_cell_and_stops_at_the_largest() {
    // 0.5 in the cell and +1 on the input: the feedback is the largest, 0.99.
    let (node, _) = delay::<f64>(2.0, 100.0, 0.5);
    let step = InputBlock::new(64, Source::Impulse(0), Source::Silence)
        .with_control(1, Source::Constant(1.0));
    let out = played_unwired(node, SHAPE, &vec![step; 8]);
    assert_near(out[200], 0.99, 1e-12, "echo 1 at the largest feedback");
    assert_near(
        out[300],
        0.99 * 0.99,
        1e-12,
        "echo 2 at the largest feedback",
    );
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let noise = Source::Noise(0.5);
    let play = |control| {
        let (node, _) = delay::<f64>(2.0, 100.0, 0.5);
        played_unwired(node, SHAPE, &script(8, 64, noise, control))
    };
    let plain = play(Source::Silence);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let bent = play(Source::Constant(bad));
        let at = plain
            .iter()
            .zip(&bent)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(at, None, "{bad}: {:?}", at.map(|i| (plain[i], bent[i])));
    }
}

#[test]
fn a_time_written_to_the_cell_glides_at_an_eighth_of_a_frame_per_frame() {
    // The cell moves from 100 to 200 frames at frame 2048 (block 32 of 64 frames), a grid point.
    // From there the delay is 100 + (n - 2048) / 8, so an impulse at frame 2048 leaves at the
    // frame m where m - delay(m) = 2048: m = (2048 + 100 - 2048 / 8) / (7 / 8) = 2162.3.
    let (node, controls) = delay::<f64>(2.0, 100.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 32 {
            controls.time.store(Seconds::new(200.0 / RATE));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(64, 64, Source::Impulse(2_048), Source::Silence),
    );
    let at = loudest(&out);
    assert!(
        (2_162..=2_163).contains(&at),
        "the impulse left at frame {at}, not at 2162 or 2163"
    );
}

#[test]
fn the_ports_are_the_signal_then_the_time_input_then_the_feedback_input_then_the_output() {
    let (mut node, _) = FeedbackDelay::<f32>::new(
        ChannelMap::STEREO,
        DelayTime::new(Seconds::new(1.0)).unwrap(),
        Seconds::new(0.1),
        Feedback::NEUTRAL,
    )
    .expect("a delay");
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
    assert!(declaration.audio_in_places().is_empty());
}

#[test]
fn the_delay_is_not_latency() {
    let (mut node, _) = delay::<f32>(2.0, 4_800.0, 0.5);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    // Noise on both control inputs, a different value every frame, and a write of both cells
    // between two points of the grid. 8704 frames are a whole number of blocks of 1, 17 and 512.
    const FRAMES: usize = 8_704;
    let play = |block: usize| {
        let (node, controls) = delay::<f64>(2.0, 1_000.0, 0.6);
        let instance = Instance::new(node).with_tweak_at(3_001, move || {
            controls.time.store(Seconds::new(1_200.0 / RATE));
            controls.feedback.store(Feedback::new(0.3).unwrap());
        });
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Noise(0.003))
            .with_control(1, Source::Noise(0.2));
        played(instance, SHAPE, &vec![step; FRAMES / block])
    };
    let whole = play(64);
    for block in [1, 17, 512] {
        assert_same_bits(&whole, &play(block), &format!("block {block}"));
    }
}

/// A delay whose time and feedback move before every block, so a check also covers cells that
/// change, in blocks where the control inputs are silent and where they are not.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = FeedbackDelay::<F>::new(
        map,
        DelayTime::new(Seconds::new(0.5)).unwrap(),
        Seconds::new(0.01),
        Feedback::new(0.5).unwrap(),
    )
    .expect("a delay");
    Instance::new(node).with_tweak(move |block| {
        controls
            .time
            .store(Seconds::new(0.001 * (1 + block % 9) as f64));
        controls
            .feedback
            .store(Feedback::new(0.1 * (1 + block % 5) as f64).unwrap());
    })
}

fn every_check<F: Float>(map: ChannelMap) {
    // A delay does not answer an impulse at its first frame, so the latency check, which needs
    // that, is not one of them.
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_delay_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_delay_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_delay_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_delay_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_delay_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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
/// feedback at most 0.5 while the cells move: a few units in the last place of an `f32` at an
/// output of about 1.
const WIDTH_BOUND: f64 = 1e-5;

#[test]
fn the_two_widths_play_the_same_stream() {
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

const BLOCK: usize = 64;

/// `loud` blocks of an impulse at the first frame, then `silent` blocks of silence.
fn ring_script(loud: usize, silent: usize, control: Source) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control);
        silent
    ]);
    script
}

#[test]
fn the_output_is_the_echo_train_until_the_ring_out_is_over_and_exact_zero_after_it() {
    let (frames, feedback) = (480usize, 0.5f64);
    let (node, _) = delay::<f64>(2.0, frames as f64, feedback);
    let silent = 400;
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, silent, Source::Silence),
    );
    assert!(
        rendered.skipped > 0 && rendered.skipped < silent,
        "{} blocks skipped",
        rendered.skipped
    );
    // Echo k is `feedback^k` at `(k + 1) * frames`: the oracle for every block the node ran.
    let heard: Vec<f64> = rendered.blocks.iter().flatten().copied().collect();
    let first_skipped = heard.len() - rendered.skipped * BLOCK;
    let mut left_out: f64 = 0.0;
    for (n, &y) in heard.iter().enumerate() {
        let want = if n > 0 && n % frames == 0 {
            feedback.powi((n / frames - 1) as i32)
        } else {
            0.0
        };
        if n < first_skipped {
            assert_near(y, want, 1e-12, &format!("frame {n}"));
        } else {
            assert_eq!(y.to_bits(), 0, "frame {n} is +0.0");
            left_out = left_out.max(want);
        }
    }
    // What the node left out is 120 dB under the impulse.
    assert!(left_out < 1e-6, "the node left out an echo of {left_out}");
}

#[test]
fn a_ring_out_longer_than_the_silence_is_never_reported_as_idle() {
    // A feedback of 0.99 over half a second rings for minutes.
    let (node, _) = delay::<f64>(2.0, 24_000.0, 0.99);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, 400, Source::Silence),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_delay_never_reports_idle_while_a_control_input_has_sound() {
    for input in 0..2 {
        let (node, _) = delay::<f64>(2.0, 480.0, 0.0);
        let mut steps = ring_script(1, 0, Source::Silence);
        steps.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence)
                .with_control(input, Source::Noise(0.0001));
            400
        ]);
        let rendered =
            render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
        assert_eq!(
            (rendered.skipped, rendered.reported),
            (0, 0),
            "control input {input}"
        );
    }
}

#[test]
fn a_delay_never_reports_idle_while_its_input_has_sound() {
    let (node, _) = delay::<f64>(2.0, 480.0, 0.0);
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 400];
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &all_loud,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_block_with_sound_in_the_middle_of_the_silence_restarts_the_count() {
    // A delay of 480 frames at 0.5 rings for 10604 frames to 120 dB. Two stretches of 6400 silent
    // frames with a loud block between them add up to more than that, but neither is long enough.
    let (node, _) = delay::<f64>(2.0, 480.0, 0.5);
    let mut steps = ring_script(1, 100, Source::Silence);
    steps.push(InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence));
    steps.extend(ring_script(0, 100, Source::Silence));
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let mut steps = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 3];
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        400
    ]);
    steps.extend(vec![
        InputBlock::new(
            BLOCK,
            Source::Noise(0.5),
            Source::Silence
        );
        3
    ]);
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        400
    ]);
    for (map, frames) in [(ChannelMap::STEREO, 480.0), (ChannelMap::MONO, 97.0)] {
        let summary = idle_is_honest(
            || {
                let (node, _) = FeedbackDelay::<f32>::new(
                    map,
                    DelayTime::new(Seconds::new(1.0)).unwrap(),
                    Seconds::new(frames / RATE),
                    Feedback::new(0.4).unwrap(),
                )
                .expect("a delay");
                Instance::new(node)
            },
            SHAPE,
            RenderConfig::default(),
            &steps,
        )
        .unwrap();
        assert!(
            summary.skipped > 100,
            "the delay was skipped in {} blocks",
            summary.skipped
        );
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_with_audio_rate_control_inputs() {
    // Skipped stretches between sound on the signal and on both control inputs.
    let loud = InputBlock::new(BLOCK, Source::Noise(0.5), Source::Noise(0.003))
        .with_control(1, Source::Noise(0.2));
    let silent = InputBlock::new(BLOCK, Source::Silence, Source::Silence);
    let mut steps = vec![loud; 3];
    steps.extend(vec![silent; 400]);
    steps.extend(vec![loud; 3]);
    steps.extend(vec![silent; 400]);
    let summary = idle_is_honest(
        || {
            let (node, _) = delay::<f32>(1.0, 480.0, 0.4);
            Instance::new(node)
        },
        SHAPE,
        RenderConfig::default(),
        &steps,
    )
    .unwrap();
    assert!(
        summary.skipped > 100,
        "the delay was skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_time_written_while_the_delay_is_skipped_is_heard_in_full_from_the_first_call_after_it() {
    // 480 frames of delay, then 400 blocks of silence (the delay is skipped for most of them), a
    // write of 960 frames, which wakes it, and an impulse 100 blocks later: the glide from 480 ran
    // over the frames skipped since, so the impulse leaves 960 frames later.
    let (node, controls) = delay::<f64>(2.0, 480.0, 0.0);
    let loud_at = 64 * 401;
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 300 {
            controls.time.store(Seconds::new(960.0 / RATE));
        }
    });
    let mut steps = ring_script(1, 400, Source::Silence);
    steps.push(InputBlock::new(
        BLOCK,
        Source::Impulse(loud_at as u64),
        Source::Silence,
    ));
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        20
    ]);
    let rendered = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &steps);
    assert!(
        rendered.skipped > 100,
        "{} blocks skipped",
        rendered.skipped
    );
    let heard: Vec<f64> = rendered.blocks.iter().flatten().copied().collect();
    assert_near(
        heard[loud_at + 960],
        1.0,
        1e-12,
        "the impulse at the written delay",
    );
}

/// A delay keeps one time ramp for each channel of [`MAX_CHANNELS`], so a wider one is refused
/// where it is made.
#[test]
fn a_delay_wider_than_the_most_channels_is_refused_where_it_is_made() {
    let make = |width: u16| {
        FeedbackDelay::<f32>::new(
            ChannelMap::default_for(ChannelCount::from_count(width)),
            DelayTime::new(Seconds::new(1.0)).unwrap(),
            Seconds::new(0.1),
            Feedback::NEUTRAL,
        )
        .map(|_| ())
    };
    let most = u16::try_from(MAX_CHANNELS).unwrap();
    assert_eq!(make(most), Ok(()));
    assert_eq!(
        make(most + 1),
        Err(DelayLayoutError::Width {
            width: MAX_CHANNELS + 1
        })
    );
}
