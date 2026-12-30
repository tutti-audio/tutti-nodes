//! The crossfade node: the checks every node passes, the two ends, the middle of each law, the
//! smootherstep of the position, the ramp, the control input and idle.

use crate::support::{
    assert_near, bits, checks_at_every_block, every_check, idle_script, rendered, samples, script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    InputBlock, Instance, Rendered, Shape, Source, f32_agrees_with_f64, idle_is_honest,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_gain::{Crossfade, CrossfadeControls, FadeLaw};
use tutti_units::Normalized;

/// Two signal inputs and the position control input.
const SHAPE: Shape = Shape::new(2, 1);

const LAWS: [FadeLaw; 2] = [FadeLaw::EqualAmplitude, FadeLaw::EqualPower];

fn position(x: f64) -> Normalized {
    Normalized::new(x).unwrap()
}

/// A mono crossfade under `law` at `fade_position` and its cell.
fn crossfade<F: Float>(law: FadeLaw, fade_position: f64) -> (Crossfade<F>, CrossfadeControls) {
    Crossfade::new(ChannelMap::MONO, law, position(fade_position))
}

/// A crossfade whose position moves before every block over the whole of 0 to 1, so a check also
/// covers a cell that changes.
fn moving<F: Float>(map: ChannelMap, law: FadeLaw) -> Instance<F> {
    moved_every(map, law, 1)
}

/// [`moving`] with its position moved once every `every` blocks: a write wakes the node, so one
/// written before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, law: FadeLaw, every: usize) -> Instance<F> {
    let (node, controls) = Crossfade::<F>::new(map, law, position(0.25));
    Instance::new(node).with_tweak(move |block| {
        controls
            .position
            .store(position((block / every % 5) as f64 / 4.0));
    })
}

#[test]
fn the_crossfade_passes_the_checks_at_f32_mono() {
    for law in LAWS {
        every_check(|| moving::<f32>(ChannelMap::MONO, law), SHAPE);
    }
}

#[test]
fn the_crossfade_passes_the_checks_at_f64_mono() {
    for law in LAWS {
        every_check(|| moving::<f64>(ChannelMap::MONO, law), SHAPE);
    }
}

#[test]
fn the_crossfade_passes_the_checks_at_f32_stereo() {
    for law in LAWS {
        every_check(|| moving::<f32>(ChannelMap::STEREO, law), SHAPE);
    }
}

#[test]
fn the_crossfade_passes_the_checks_at_f64_stereo() {
    for law in LAWS {
        every_check(|| moving::<f64>(ChannelMap::STEREO, law), SHAPE);
    }
}

#[test]
fn the_crossfade_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for law in LAWS {
        checks_at_every_block(|| moving::<f32>(ChannelMap::MONO, law), SHAPE);
    }
}

#[test]
fn the_two_widths_play_the_same_crossfade() {
    for law in LAWS {
        f32_agrees_with_f64(
            || moving::<f32>(ChannelMap::STEREO, law),
            || moving::<f64>(ChannelMap::STEREO, law),
            SHAPE,
            RenderConfig::default(),
            None,
            1e-6,
        )
        .unwrap();
    }
}

#[test]
fn the_ports_are_the_two_signals_then_the_position_input_then_the_output() {
    let (mut node, _) =
        Crossfade::<f32>::new(ChannelMap::STEREO, FadeLaw::EqualPower, position(0.5));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(
        inputs,
        [ChannelMap::STEREO, ChannelMap::STEREO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// The steady output of a mono f64 crossfade at `fade_position` over constants `first` and `second`.
fn steady_blend(law: FadeLaw, fade_position: f64, first: f64, second: f64) -> f64 {
    let (node, _) = crossfade::<f64>(law, fade_position);
    let step = InputBlock::new(64, Source::Constant(first), Source::Silence)
        .with_signal(1, Source::Constant(second));
    let heard = samples(Instance::new(node), SHAPE, &vec![step; 3]);
    assert!(
        heard[64..].iter().all(|&x| x == heard[64]),
        "the blend is not steady"
    );
    heard[64]
}

#[test]
fn position_0_is_the_first_signal_and_position_1_the_second_for_each_law() {
    for law in LAWS {
        assert_eq!(steady_blend(law, 0.0, 0.3, 0.7), 0.3, "{law:?}");
        assert_eq!(steady_blend(law, 1.0, 0.3, 0.7), 0.7, "{law:?}");
    }
}

#[test]
fn the_equal_power_law_is_3_db_down_on_each_signal_at_the_middle() {
    for (first, second) in [(1.0, 0.0), (0.0, 1.0)] {
        let gain = steady_blend(FadeLaw::EqualPower, 0.5, first, second);
        assert_near(
            gain,
            std::f64::consts::FRAC_1_SQRT_2,
            1e-12,
            "the gain at the middle",
        );
        assert_near(
            20.0 * gain.log10(),
            -3.010_299_956_639_812,
            1e-9,
            "the gain in decibels",
        );
    }
}

#[test]
fn the_equal_amplitude_law_is_half_of_each_signal_at_the_middle() {
    for (first, second) in [(1.0, 0.0), (0.0, 1.0)] {
        assert_near(
            steady_blend(FadeLaw::EqualAmplitude, 0.5, first, second),
            0.5,
            1e-15,
            "the gain at the middle",
        );
    }
}

#[test]
fn the_gains_sum_to_one_under_equal_amplitude_and_their_squares_under_equal_power() {
    for at in [0.0, 0.125, 0.3, 0.5, 0.75, 0.9, 1.0] {
        let sum = |law| {
            (
                steady_blend(law, at, 1.0, 0.0),
                steady_blend(law, at, 0.0, 1.0),
            )
        };
        let (out, incoming) = sum(FadeLaw::EqualAmplitude);
        assert_near(out + incoming, 1.0, 1e-12, &format!("the sum at {at}"));
        let (out, incoming) = sum(FadeLaw::EqualPower);
        assert_near(
            out * out + incoming * incoming,
            1.0,
            1e-12,
            &format!("the power at {at}"),
        );
    }
}

#[test]
fn the_equal_amplitude_gains_follow_the_smootherstep_of_the_position() {
    // At x = 1/4 the smootherstep is 0.103515625.
    let s = smootherstep(0.25);
    assert_near(s, 0.103_515_625, 1e-15, "the oracle");
    assert_near(
        steady_blend(FadeLaw::EqualAmplitude, 0.25, 1.0, 0.0),
        1.0 - s,
        1e-12,
        "first signal",
    );
    assert_near(
        steady_blend(FadeLaw::EqualAmplitude, 0.25, 0.0, 1.0),
        s,
        1e-12,
        "second signal",
    );
}

/// The smootherstep `6x^5 - 15x^4 + 10x^3`.
fn smootherstep(x: f64) -> f64 {
    x * x * x * (10.0 + x * (6.0 * x - 15.0))
}

#[test]
fn a_position_between_two_1024ths_is_read_as_it_is() {
    // The smootherstep at 257.3 / 1024 and at 257 / 1024 differ by about 3e-4, far more than the
    // bound, so a position rounded to a multiple of 1/1024 would fail.
    let at = 257.3 / 1024.0;
    let gain = steady_blend(FadeLaw::EqualAmplitude, at, 0.0, 1.0);
    assert_near(gain, smootherstep(at), 1e-12, "the gain");
    assert!(
        (smootherstep(at) - smootherstep(257.0 / 1024.0)).abs() > 1e-5,
        "the oracle tells the rounded position from the exact one"
    );
}

#[test]
fn the_ends_and_the_middle_of_each_law_are_exact() {
    // Position 0 is (1, 0) and 1 is (0, 1) with no residue of a cosine; the middle of the equal
    // amplitude law is exactly one half of each, and of the equal power law the square root of a half to the last digit.
    for law in LAWS {
        assert_eq!(steady_blend(law, 0.0, 1.0, 0.0), 1.0, "{law:?} first at 0");
        assert_eq!(steady_blend(law, 0.0, 0.0, 1.0), 0.0, "{law:?} second at 0");
        assert_eq!(steady_blend(law, 1.0, 1.0, 0.0), 0.0, "{law:?} first at 1");
        assert_eq!(steady_blend(law, 1.0, 0.0, 1.0), 1.0, "{law:?} second at 1");
    }
    for (first, second) in [(1.0, 0.0), (0.0, 1.0)] {
        assert_eq!(
            steady_blend(FadeLaw::EqualAmplitude, 0.5, first, second),
            0.5
        );
        assert_near(
            steady_blend(FadeLaw::EqualPower, 0.5, first, second),
            std::f64::consts::FRAC_1_SQRT_2,
            2e-16,
            "the equal power middle",
        );
    }
}

/// A mono f64 crossfade at 0 under `law` whose cell moves to `fade_position` before block 1 of blocks of
/// `block` frames over a constant 1.0 on the first input, heard as one sequence.
fn written_before_block_1(law: FadeLaw, fade_position: f64, block: usize) -> Vec<f64> {
    let (node, controls) = crossfade::<f64>(law, 0.0);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == 1 {
            controls.position.store(position(fade_position));
        }
    });
    let step = InputBlock::new(block, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Silence);
    samples(instance, SHAPE, &vec![step; 4])
}

#[test]
fn the_gains_move_in_a_straight_line_to_the_new_position_in_16_frames_from_a_grid_point() {
    // Written before frame 32, a grid point; the first signal's gain goes from 1 to 0.5.
    let heard = written_before_block_1(FadeLaw::EqualAmplitude, 0.5, 32);
    assert!(heard[..32].iter().all(|&x| x == 1.0));
    for i in 0..16 {
        assert_near(
            heard[32 + i],
            1.0 + (0.5 - 1.0) * (i + 1) as f64 / 16.0,
            1e-12,
            &format!("ramp frame {i}"),
        );
    }
    assert!(heard[48..].iter().all(|&x| x == 0.5));
}

#[test]
fn a_position_written_between_two_grid_points_is_aimed_at_the_next_one() {
    let heard = written_before_block_1(FadeLaw::EqualAmplitude, 0.5, 40);
    assert!(heard[..48].iter().all(|&x| x == 1.0));
    assert_near(heard[48], 1.0 - 0.5 / 16.0, 1e-12, "first ramp frame");
}

#[test]
fn a_control_input_adds_to_the_position_and_the_sum_stays_between_0_and_1() {
    let with_input = |at: f64, input: f64| {
        let (node, _) = crossfade::<f64>(FadeLaw::EqualAmplitude, at);
        let step = InputBlock::new(64, Source::Constant(1.0), Source::Constant(input))
            .with_signal(1, Source::Silence);
        *samples(Instance::new(node), SHAPE, &vec![step; 3])
            .last()
            .unwrap()
    };
    assert_near(with_input(0.0, 0.5), 0.5, 1e-15, "0 plus 0.5");
    assert_near(with_input(0.25, 0.25), 0.5, 1e-15, "0.25 plus 0.25");
    assert_eq!(
        with_input(0.5, 3.0),
        0.0,
        "past 1 reads as 1: the second signal alone"
    );
    assert_eq!(
        with_input(0.5, -3.0),
        1.0,
        "below 0 reads as 0: the first signal alone"
    );
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let play = |control| {
        let (node, _) = crossfade::<f64>(FadeLaw::EqualPower, 0.3);
        samples(
            Instance::new(node),
            SHAPE,
            &script(4, 64, Source::Noise(0.5), control),
        )
    };
    let want = bits(&play(Source::Silence));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(bits(&play(Source::Constant(bad))), want, "{bad}");
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for law in LAWS {
        for block in [64, 100] {
            let summary = idle_is_honest(
                || moved_every::<f32>(ChannelMap::STEREO, law, 5),
                SHAPE,
                config,
                &idle_script(block),
            )
            .unwrap();
            assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
            let summary = idle_is_honest(
                || moved_every::<f64>(ChannelMap::MONO, law, 5),
                SHAPE,
                config,
                &idle_script(block),
            )
            .unwrap();
            assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
        }
    }
}

fn rendered_crossfade(node: Crossfade<f64>, steps: &[InputBlock]) -> Rendered {
    rendered(Instance::new(node), SHAPE, steps)
}

#[test]
fn a_crossfade_reports_idle_once_both_signals_are_silent_and_never_while_either_has_sound() {
    let (node, _) = crossfade::<f64>(FadeLaw::EqualPower, 0.3);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered_crossfade(node, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));

    for loud in [0, 1] {
        let (node, _) = crossfade::<f64>(FadeLaw::EqualPower, 0.3);
        let step = InputBlock::new(64, Source::Silence, Source::Silence)
            .with_signal(loud, Source::Noise(0.5));
        let seen = rendered_crossfade(node, &vec![step; 40]);
        assert_eq!(
            (seen.reported, seen.skipped),
            (0, 0),
            "sound on input {loud}"
        );
    }
    let (node, _) = crossfade::<f64>(FadeLaw::EqualPower, 0.3);
    let seen = rendered_crossfade(node, &script(40, 64, Source::Silence, Source::Noise(0.1)));
    assert_eq!(
        (seen.reported, seen.skipped),
        (0, 0),
        "sound on the control input"
    );
}

#[test]
fn a_crossfade_does_not_report_idle_before_its_gains_have_arrived() {
    // Blocks of 8 frames; the position is written before block 2 (frame 16, a grid point) over
    // silent signals. The ramps of 16 frames end after block 3: blocks 4 to 9 are skipped.
    let (node, controls) = crossfade::<f64>(FadeLaw::EqualPower, 0.0);
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.position.store(position(1.0));
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 6));
}

#[test]
fn a_position_written_while_the_node_is_skipped_wakes_it_and_is_reached_over_silence() {
    let (node, controls) = crossfade::<f64>(FadeLaw::EqualAmplitude, 0.0);
    let loud = InputBlock::new(64, Source::Constant(1.0), Source::Silence);
    let quiet = InputBlock::new(64, Source::Silence, Source::Silence);
    let mut steps = vec![loud; 2];
    steps.extend(vec![quiet; 4]);
    steps.push(loud);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 4 {
            controls.position.store(position(1.0));
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    // The write wakes the node for block 4, whose 64 frames the ramp of 16 ends in: blocks 3 and 5
    // are skipped.
    assert_eq!(seen.skipped, 2);
    // Both inputs read 1.0 and the position is 1: the second signal alone, from the first frame.
    assert!(
        seen.blocks[6].iter().all(|&x| x == 1.0),
        "{:?}",
        &seen.blocks[6][..4]
    );
}
