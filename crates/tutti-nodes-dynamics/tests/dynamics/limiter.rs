//! The limiter: the ceiling, the static gain, the lookahead as latency, the release, the control
//! inputs and idle.

use crate::support::{
    BLOCK, amplitude, assert_near, assert_widths_agree, blocks, driven_between_silences,
    driven_is_the_same_at_every_cut, every_check, first_frame_acted_on, honest_idle_skips, idle_of,
    idle_script, input_is_the_moved_cell, played, played_unwired, skipped_and_running, to_decibels,
    zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_idle::Idle;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_dynamics::{Detection, Limiter, LimiterControls, Lookahead};
use tutti_units::{Db, Seconds};

const SHAPE: Shape = Shape::new(1, 3);

/// A lookahead of 1 ms: 48 frames at the rate of the tests.
fn lookahead() -> Lookahead {
    Lookahead::new(Seconds::new(0.001)).unwrap()
}

/// A limiter over `map` at -6 dB, a ceiling of -1 dB and a release of 5 ms.
fn limiter<F: Float>(map: ChannelMap, detection: Detection) -> (Limiter<F>, LimiterControls) {
    let (node, cells) = Limiter::new(map, lookahead(), detection);
    cells.threshold.store(Db::new(-6.0));
    cells.ceiling.store(Db::new(-1.0));
    cells.release.store(Seconds::new(0.005));
    (node, cells)
}

/// A limiter whose cells move to new values before every block.
fn moving<F: Float>(map: ChannelMap, detection: Detection) -> Instance<F> {
    let (node, cells) = Limiter::<F>::new(map, lookahead(), detection);
    Instance::new(node).with_tweak(move |block| {
        cells
            .threshold
            .store(Db::new(-6.0 * (1 + block % 5) as f64));
        cells.ceiling.store(Db::new(-0.5 * (1 + block % 4) as f64));
        cells
            .release
            .store(Seconds::new(0.001 * (1 + block % 5) as f64));
    })
}

#[test]
fn the_limiter_passes_the_checks_with_either_detection() {
    for detection in [Detection::SamplePeak, Detection::TruePeak] {
        every_check::<f32>(|| moving(ChannelMap::MONO, detection), SHAPE);
        every_check::<f64>(|| moving(ChannelMap::STEREO, detection), SHAPE);
    }
}

#[test]
fn the_two_widths_play_the_same_stream() {
    for detection in [Detection::SamplePeak, Detection::TruePeak] {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, detection),
            || moving::<f64>(ChannelMap::STEREO, detection),
            SHAPE,
            1e-4,
        );
    }
}

/// The largest sample of `out` in magnitude.
fn peak(out: &[f64]) -> f64 {
    out.iter().fold(0.0, |peak, x| f64::max(peak, x.abs()))
}

#[test]
fn no_output_sample_is_over_the_ceiling_for_noise_twelve_db_over_full_scale() {
    // Noise of amplitude 4 is 12 dB over full scale; the ceiling is -1 dB.
    let ceiling = amplitude(-1.0);
    let script = blocks(
        40,
        InputBlock::new(480, Source::Noise(4.0), Source::Silence),
    );
    for detection in [Detection::SamplePeak, Detection::TruePeak] {
        let out = played(
            limiter::<f64>(ChannelMap::MONO, detection).0,
            SHAPE,
            &script,
        );
        assert!(
            peak(&out) <= ceiling * (1.0 + 1e-12),
            "{detection:?}: the peak {} is over the ceiling {ceiling}",
            peak(&out)
        );
        assert!(
            peak(&out) > 0.5 * ceiling,
            "{detection:?}: the limiter passes sound"
        );
        let out = played(
            limiter::<f32>(ChannelMap::STEREO, detection).0,
            SHAPE,
            &script,
        );
        assert!(
            peak(&out) <= ceiling * (1.0 + 2.0 * f64::from(f32::EPSILON)),
            "{detection:?} in f32: the peak {} is over the ceiling {ceiling}",
            peak(&out)
        );
    }
}

#[test]
fn a_level_over_the_threshold_comes_out_at_the_ceiling() {
    let script = blocks(
        8,
        InputBlock::new(480, Source::Constant(4.0), Source::Silence),
    );
    let out = played(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &script,
    );
    assert_near(*out.last().unwrap(), amplitude(-1.0), 1e-12, "the ceiling");
}

#[test]
fn a_level_under_the_threshold_is_moved_by_the_drive() {
    // -20 dB is under -6 dB: the gain is ceiling - threshold = 5 dB.
    let script = blocks(
        8,
        InputBlock::new(480, Source::Constant(0.1), Source::Silence),
    );
    let out = played(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &script,
    );
    assert_near(
        *out.last().unwrap(),
        0.1 * amplitude(5.0),
        1e-12,
        "the drive",
    );
}

#[test]
fn the_declared_latency_is_the_lookahead_and_the_signal_arrives_that_late() {
    let (mut node, _) = limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency().get().get(), 48);
    let script = blocks(
        2,
        InputBlock::new(480, Source::Constant(0.1), Source::Silence),
    );
    let out = played(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &script,
    );
    assert!(out[..48].iter().all(|&x| x == 0.0), "{:?}", &out[..4]);
    assert!(out[48] > 0.0);
}

#[test]
fn a_true_peak_limiter_declares_the_detector_delay_on_top_of_the_lookahead() {
    let (mut node, _) = limiter::<f64>(ChannelMap::MONO, Detection::TruePeak);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let latency = declaration.latency().get().get();
    assert!(latency > 48, "{latency} frames");
    let script = blocks(
        2,
        InputBlock::new(480, Source::Constant(0.1), Source::Silence),
    );
    let out = played(
        limiter::<f64>(ChannelMap::MONO, Detection::TruePeak).0,
        SHAPE,
        &script,
    );
    assert!(out[..latency].iter().all(|&x| x == 0.0));
    assert!(out[latency] > 0.0);
}

/// The output of 0.1 where the frame playing is `since` frames after the last frame of the peak of
/// a recovery from `g0` toward `drive` with a time constant of `tau` frames. The envelope there is
/// `drive + (g0 - drive) e^(-since / tau)`, and the gain is its mean over the 49 frames up to that
/// one, the lookahead of 48 and one.
fn recovering(g0: f64, drive: f64, tau: f64, since: usize) -> f64 {
    let envelope = |t: usize| drive + (g0 - drive) * (-(t as f64) / tau).exp();
    let mean = (0..=48)
        .map(|back| envelope(since.saturating_sub(back)))
        .sum::<f64>()
        / 49.0;
    0.1 * mean
}

#[test]
fn the_gain_recovers_over_the_release_time_constant_after_the_peak() {
    // A constant 4.0 for 2400 frames, then 0.1. The gain falls to g0 = ceiling / 4 and, once the
    // peak has entered the detector, the envelope recovers toward the drive with a time constant of
    // 240 frames; the frame 240 after the peak's last plays the latency later.
    let g0 = amplitude(-1.0) / 4.0;
    let drive = amplitude(5.0);
    let loud = InputBlock::new(480, Source::Constant(4.0), Source::Silence);
    let quiet = InputBlock::new(480, Source::Constant(0.1), Source::Silence);
    let mut script = blocks(5, loud);
    script.extend(blocks(2, quiet));
    let out = played(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &script,
    );
    let at = 2_400 + 48 + 239;
    let want = recovering(g0, drive, 240.0, 240);
    assert_near(
        out[at],
        want,
        1e-6 * want,
        "one release time constant after the peak",
    );
    // The output a frame before the peak leaves the window is still the peak's, at the ceiling.
    assert_near(
        out[2_400 + 47],
        amplitude(-1.0),
        1e-12,
        "the last frame of the peak",
    );
}

#[test]
fn a_true_peak_limiter_limits_the_reconstructed_peak_a_sample_peak_limiter_leaves_over() {
    // A sine of 0.2 cycles a frame and amplitude 1: its samples reach sin(72 deg) = 0.951, 0.44 dB
    // under the 1 of the waveform between them. Both limiters bring what they read to the ceiling of
    // -1 dB, so the true-peak limiter's samples end 0.44 dB under the sample-peak limiter's.
    let script = blocks(20, InputBlock::new(480, Source::Sine(0.2), Source::Silence));
    let ceiling = amplitude(-1.0);
    let sample = played(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &script,
    );
    let true_peak = played(
        limiter::<f64>(ChannelMap::MONO, Detection::TruePeak).0,
        SHAPE,
        &script,
    );
    let tail = |out: &[f64]| peak(&out[out.len() - 480..]);
    assert_near(
        tail(&sample),
        ceiling,
        1e-9,
        "the sample-peak limiter at the ceiling",
    );
    let difference = to_decibels(tail(&true_peak) / tail(&sample));
    let want = to_decibels((72.0f64.to_radians()).sin());
    assert_near(
        difference,
        want,
        0.1,
        "the true peak under the sample peak, in dB",
    );
}

#[test]
fn a_ceiling_input_moves_the_ceiling_in_db() {
    // The ceiling of -1 dB with an input of -3 dB is -4 dB.
    let step = InputBlock::new(480, Source::Constant(4.0), Source::Silence)
        .with_control(1, Source::Constant(-3.0));
    let out = played_unwired(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &blocks(8, step),
    );
    assert_near(
        *out.last().unwrap(),
        amplitude(-4.0),
        1e-12,
        "the ceiling at -4 dB",
    );
}

#[test]
fn a_threshold_input_moves_the_drive() {
    // The threshold of -6 dB with an input of +5 dB is -1 dB, the ceiling: the drive is 0 dB.
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_control(0, Source::Constant(5.0));
    let out = played_unwired(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &blocks(8, step),
    );
    assert_near(*out.last().unwrap(), 0.1, 1e-12, "no drive");
}

#[test]
fn a_release_input_of_plus_one_octave_doubles_the_release() {
    let g0 = amplitude(-1.0) / 4.0;
    let drive = amplitude(5.0);
    let loud = InputBlock::new(480, Source::Constant(4.0), Source::Silence)
        .with_control(2, Source::Constant(1.0));
    let quiet = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_control(2, Source::Constant(1.0));
    let mut script = blocks(5, loud);
    script.extend(blocks(2, quiet));
    let out = played(
        limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak).0,
        SHAPE,
        &script,
    );
    // 480 frames of time constant: 480 frames after the peak's last.
    let want = recovering(g0, drive, 480.0, 480);
    assert_near(
        out[2_400 + 48 + 479],
        want,
        1e-6 * want,
        "a release of 10 ms",
    );
}

#[test]
fn a_release_under_a_millisecond_reads_as_a_millisecond() {
    let (node, cells) = limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak);
    cells.release.store(Seconds::new(1e-9));
    let g0 = amplitude(-1.0) / 4.0;
    let drive = amplitude(5.0);
    let loud = InputBlock::new(480, Source::Constant(4.0), Source::Silence);
    let quiet = InputBlock::new(480, Source::Constant(0.1), Source::Silence);
    let mut script = blocks(5, loud);
    script.extend(blocks(2, quiet));
    let out = played(node, SHAPE, &script);
    let want = recovering(g0, drive, 48.0, 48);
    assert_near(out[2_400 + 48 + 47], want, 1e-6 * want, "a release of 1 ms");
}

#[test]
fn the_ports_are_the_signal_the_control_inputs_then_the_output() {
    let (mut node, _) = limiter::<f32>(ChannelMap::STEREO, Detection::SamplePeak);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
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
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

fn script(loud: usize, silent: usize, control: Source) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Constant(0.5), Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control);
        silent
    ]);
    script
}

#[test]
fn the_limiter_is_skipped_once_its_lookahead_and_release_have_run_out() {
    // The lookahead of 48 frames and one more, then a release of 1 ms (a time constant of 48 frames)
    // to 120 dB down under the moving average: 691 frames, 740 in all: 12 blocks of 64. The silent
    // blocks after the 12th are skipped.
    let (node, cells) = limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak);
    cells.release.store(Seconds::new(0.001));
    let (skipped, reported) = idle_of(node, SHAPE, &script(8, 100, Source::Silence));
    assert_eq!(reported, 1, "one call reports");
    assert!(
        (87..=89).contains(&skipped),
        "{skipped} blocks skipped, want 88"
    );
}

#[test]
fn a_limiter_never_reports_idle_while_an_input_has_sound() {
    let (node, _) = limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak);
    assert_eq!(
        idle_of(node, SHAPE, &script(1, 300, Source::Noise(0.1))),
        (0, 0)
    );
    let (node, _) = limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak);
    let loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 300];
    assert_eq!(idle_of(node, SHAPE, &loud), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    // The lookahead of 5 ms is 240 frames, longer than a block: the delayed sound is still to come
    // out of the first silent blocks.
    for detection in [Detection::SamplePeak, Detection::TruePeak] {
        let skipped = honest_idle_skips(
            || {
                let (node, cells) =
                    Limiter::<f64>::new(ChannelMap::STEREO, Lookahead::DEFAULT, detection);
                cells.release.store(Seconds::new(0.001));
                Instance::new(node)
            },
            SHAPE,
            &idle_script(1, 100, 2.0),
        );
        assert!(skipped > 70, "{detection:?}: {skipped} blocks skipped");
    }
}

fn sample_peak<F: Float>() -> Instance<F> {
    Instance::new(limiter::<F>(ChannelMap::MONO, Detection::SamplePeak).0)
}

/// A constant 4 for 4800 frames, far over the threshold, then 0.1, under it: the gain recovers.
fn over_then_under() -> Vec<InputBlock> {
    vec![
        InputBlock::new(4_800, Source::Constant(4.0), Source::Silence),
        InputBlock::new(960, Source::Constant(0.1), Source::Silence),
    ]
}

#[test]
fn a_limiter_control_input_is_added_to_its_cell_once() {
    let moved = |set: &dyn Fn(&LimiterControls)| {
        let (node, cells) = limiter::<f64>(ChannelMap::MONO, Detection::SamplePeak);
        set(&cells);
        Instance::new(node)
    };
    let under = [InputBlock::new(
        4_800,
        Source::Constant(0.1),
        Source::Silence,
    )];
    let over = [InputBlock::new(
        4_800,
        Source::Constant(4.0),
        Source::Silence,
    )];
    let recovering = over_then_under();
    let cases = [
        (
            moved(&|c| c.threshold.store(Db::new(-4.0))),
            &under[..],
            (0, 2.0),
        ),
        (
            moved(&|c| c.ceiling.store(Db::new(-3.0))),
            &over[..],
            (1, -2.0),
        ),
        (
            moved(&|c| c.release.store(Seconds::new(0.01))),
            &recovering[..],
            (2, 1.0),
        ),
    ];
    for (moved, script, input) in cases {
        input_is_the_moved_cell(sample_peak, moved, SHAPE, script, input);
    }
}

#[test]
fn a_limiter_control_input_acts_on_the_frame_that_enters_the_detector() {
    // The offsets are of the frame that enters the detector, 48 frames before it plays. A step of
    // 1 at frame 6001 that turns the gain down is heard at once, as the lookahead turns down
    // ahead of a peak (the threshold, under it: less drive). One that turns the gain up is heard
    // when that frame plays (the ceiling), and so is a step of the release during a recovery.
    let under = blocks(
        20,
        InputBlock::new(480, Source::Constant(0.1), Source::Silence),
    );
    for (control, heard) in [(0, 6_001), (1, 6_001 + 48)] {
        assert_eq!(
            first_frame_acted_on(
                sample_peak::<f64>,
                SHAPE,
                &under,
                control,
                Source::Step(6_001)
            ),
            Some(heard),
            "input {control}"
        );
    }
    assert_eq!(
        first_frame_acted_on(
            sample_peak::<f64>,
            SHAPE,
            &over_then_under(),
            2,
            Source::Step(5_001)
        ),
        Some(5_001 + 48),
    );
}

#[test]
fn zero_and_non_finite_limiter_inputs_move_nothing() {
    zero_and_nan_inputs_move_nothing(sample_peak::<f32>, SHAPE, Source::Noise(2.0));
}

#[test]
fn a_driven_limiter_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    for detection in [Detection::SamplePeak, Detection::TruePeak] {
        driven_is_the_same_at_every_cut(
            || Instance::new(limiter::<f64>(ChannelMap::MONO, detection).0),
            SHAPE,
        );
    }
}

#[test]
fn a_driven_limiter_is_skipped_and_gives_the_sound_of_one_that_runs_the_silence() {
    // The node clears its state once the gain is within the idle floor of rest, and a node that
    // runs the silence is still recovering within that floor, not at rest: the two differ by less
    // than the floor until a peak takes the gain.
    let script = driven_between_silences(SHAPE, 100);
    let (skipped, running, blocks) = skipped_and_running(sample_peak::<f64>, SHAPE, &script);
    assert!(blocks > 0);
    let floor = amplitude(Idle::FLOOR.get());
    for (at, (a, b)) in skipped.iter().zip(&running).enumerate() {
        assert!(
            (a - b).abs() <= floor,
            "sample {at}: skipping gives {a:e} where running gives {b:e}",
        );
    }
}
