//! The gain node: the checks every node passes, the amplitude of a gain in decibels, the ramp, the
//! control input, the range and idle.

use crate::support::{
    assert_near, bits, checks_at_every_block, every_check, idle_script, rendered, samples, script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    InputBlock, Instance, Rendered, Shape, Source, f32_agrees_with_f64, idle_is_honest,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_gain::{Gain, GainControls};
use tutti_units::Db;

/// One signal input and the gain control input.
const SHAPE: Shape = Shape::new(1, 1);

/// A mono gain at `db` and its cell.
fn gain<F: Float>(db: f64) -> (Gain<F>, GainControls) {
    Gain::new(ChannelMap::MONO, Db::new(db))
}

/// A gain whose cell moves to a new value before every block, one of them to the lowest gain, so a
/// check also covers a cell that changes, in blocks where the control input is silent and where it
/// is not.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    moved_every(map, 1)
}

/// [`moving`] with its cell moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, every: usize) -> Instance<F> {
    let (node, controls) = Gain::<F>::new(map, Db::new(-6.0));
    Instance::new(node).with_tweak(move |block| {
        controls.gain.store(match block / every % 7 {
            6 => GainControls::MIN,
            n => Db::new(-3.0 * n as f64),
        });
    })
}

#[test]
fn the_gain_passes_the_checks_at_f32_mono() {
    every_check(|| moving::<f32>(ChannelMap::MONO), SHAPE);
}

#[test]
fn the_gain_passes_the_checks_at_f64_mono() {
    every_check(|| moving::<f64>(ChannelMap::MONO), SHAPE);
}

#[test]
fn the_gain_passes_the_checks_at_f32_stereo() {
    every_check(|| moving::<f32>(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_gain_passes_the_checks_at_f64_stereo() {
    every_check(|| moving::<f64>(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(|| moving::<f32>(ChannelMap::MONO), SHAPE);
}

/// The bound on the difference of the f32 and f64 output of a gain fed noise of amplitude 0.5 while
/// its cell moves, over gains of at most 1: a few units in the last place of an f32.
const WIDTH_BOUND: f64 = 1e-6;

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

#[test]
fn the_ports_are_the_signal_then_the_gain_input_then_the_output() {
    let (mut node, _) = Gain::<f32>::new(ChannelMap::STEREO, Db::new(0.0));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// A mono f64 gain at `db` over `blocks` blocks of 64 frames of a constant `level`.
fn constant_through(db: f64, level: f64, blocks: usize) -> Vec<f64> {
    let (node, _) = gain::<f64>(db);
    samples(
        Instance::new(node),
        SHAPE,
        &script(blocks, 64, Source::Constant(level), Source::Silence),
    )
}

#[test]
fn a_gain_of_zero_db_passes_the_signal_bit_for_bit() {
    let heard = constant_through(0.0, 0.3, 4);
    assert!(
        heard.iter().all(|&x| x == 0.3),
        "a gain of 0 dB changed the signal"
    );
}

#[test]
fn a_gain_of_20_db_is_ten_and_one_of_minus_20_db_is_a_tenth() {
    for (db, want) in [(20.0, 10.0), (-20.0, 0.1), (40.0, 100.0), (-40.0, 0.01)] {
        let heard = constant_through(db, 1.0, 4);
        for (n, &x) in heard.iter().enumerate() {
            assert_near(x, want, 1e-12, &format!("{db} dB at frame {n}"));
        }
    }
}

#[test]
fn a_gain_of_minus_6_db_is_the_amplitude_0_501_and_plus_6_db_is_1_995() {
    // 10^(-6/20) and 10^(6/20), to 15 digits.
    assert_near(
        constant_through(-6.0, 1.0, 2)[100],
        0.501_187_233_627_272_3,
        1e-12,
        "-6 dB",
    );
    assert_near(
        constant_through(6.0, 1.0, 2)[100],
        1.995_262_314_968_879_6,
        1e-12,
        "+6 dB",
    );
}

#[test]
fn a_gain_scales_each_channel_of_a_stereo_signal_alike() {
    let (node, _) = Gain::<f64>::new(ChannelMap::STEREO, Db::new(-20.0));
    let step = InputBlock::new(64, Source::Noise(0.5), Source::Silence);
    let heard = samples(Instance::new(node), SHAPE, &vec![step; 4]);
    for (block, planes) in heard.chunks(128).enumerate() {
        for (channel, plane) in planes.chunks(64).enumerate() {
            for (frame, &x) in plane.iter().enumerate() {
                let input = Source::Noise(0.5).sample_at(0, channel, (block * 64 + frame) as u64);
                assert_near(
                    x,
                    0.1 * input,
                    1e-12,
                    &format!("channel {channel} block {block} frame {frame}"),
                );
            }
        }
    }
}

#[test]
fn the_lowest_gain_is_exact_silence_and_the_one_above_it_is_not() {
    let heard = constant_through(GainControls::MIN.get(), 1.0, 4);
    assert!(
        heard.iter().all(|x| x.to_bits() == 0),
        "-144 dB is not +0.0"
    );
    let above = constant_through(-143.0, 1.0, 4);
    assert_near(above[100], 10f64.powf(-143.0 / 20.0), 1e-18, "-143 dB");
    assert!(above[100] > 0.0);
}

#[test]
fn a_cell_below_the_lowest_gain_reads_as_silence_and_one_above_the_highest_reads_as_60_db() {
    let (node, controls) = gain::<f64>(0.0);
    controls.gain.store(Db::new(-500.0));
    let low = samples(
        Instance::new(node),
        SHAPE,
        &script(3, 64, Source::Constant(1.0), Source::Silence),
    );
    assert!(low.iter().all(|x| x.to_bits() == 0));
    let (node, controls) = gain::<f64>(0.0);
    controls.gain.store(Db::new(500.0));
    let high = samples(
        Instance::new(node),
        SHAPE,
        &script(3, 64, Source::Constant(1.0), Source::Silence),
    );
    assert_near(high[150], 1_000.0, 1e-9, "+60 dB");
}

/// A mono f64 gain whose cell moves to `db` before block `block_index` of a script of constant 1.0 in blocks
/// of `block` frames, heard as one sequence.
fn moved_at_block(block_index: usize, block: usize, db: f64, blocks: usize) -> Vec<f64> {
    let (node, controls) = gain::<f64>(0.0);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == block_index {
            controls.gain.store(Db::new(db));
        }
    });
    samples(
        instance,
        SHAPE,
        &script(blocks, block, Source::Constant(1.0), Source::Silence),
    )
}

#[test]
fn a_new_gain_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point() {
    // Written before the block that starts at frame 32, a grid point.
    let heard = moved_at_block(1, 32, -20.0, 4);
    assert!(heard[..32].iter().all(|&x| x == 1.0));
    for i in 0..16 {
        let want = 1.0 + (0.1 - 1.0) * (i + 1) as f64 / 16.0;
        assert_near(heard[32 + i], want, 1e-12, &format!("ramp frame {i}"));
    }
    for (n, &x) in heard.iter().enumerate().skip(48) {
        assert_near(x, 0.1, 1e-12, &format!("frame {n} after the ramp"));
    }
}

#[test]
fn a_write_between_two_grid_points_is_aimed_at_the_next_one() {
    // The block starts at frame 40; the next grid point is frame 48. Frames 40..48 keep the old gain.
    let heard = moved_at_block(1, 40, -20.0, 4);
    assert!(heard[..48].iter().all(|&x| x == 1.0));
    assert_near(heard[48], 1.0 - 0.9 / 16.0, 1e-12, "first ramp frame");
    assert_near(heard[63], 0.1, 1e-12, "last ramp frame");
}

#[test]
fn a_control_input_of_plus_20_db_multiplies_the_gain_by_ten() {
    let (node, _) = gain::<f64>(-20.0);
    let heard = samples(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Constant(0.5), Source::Constant(20.0)),
    );
    // The cell is at -20 dB and the first aim is at 0 dB: the ramp is 16 frames from 0.1 to 1.
    assert_near(heard[0], 0.5 * (0.1 + 0.9 / 16.0), 1e-12, "first frame");
    for (n, &x) in heard.iter().enumerate().skip(16) {
        assert_near(x, 0.5, 1e-12, &format!("frame {n}"));
    }
}

#[test]
fn a_control_input_is_read_at_the_frames_that_are_multiples_of_16() {
    // The input is 0 before frame 20 and +1 dB from it on. Frame 16 reads 0 dB and frame 32 reads
    // +1 dB: the gain stays 1 until frame 32, then ramps to 10^(1/20) in 16 frames. Blocks of 17
    // cross the grid points.
    let (node, _) = gain::<f64>(0.0);
    let step = InputBlock::new(17, Source::Constant(1.0), Source::Silence)
        .with_control(0, Source::Step(20));
    let heard = samples(Instance::new(node), SHAPE, &vec![step; 4]);
    let high = 10f64.powf(1.0 / 20.0);
    assert!(
        heard[..32].iter().all(|&x| x == 1.0),
        "the gain moved before frame 32"
    );
    for i in 0..16 {
        let want = 1.0 + (high - 1.0) * (i + 1) as f64 / 16.0;
        assert_near(heard[32 + i], want, 1e-12, &format!("ramp frame {i}"));
    }
    assert_near(heard[48], high, 1e-12, "frame 48");
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _) = gain::<f64>(-6.0);
        samples(
            Instance::new(node),
            SHAPE,
            &script(4, 64, Source::Noise(0.5), control),
        )
    };
    let want = bits(&cell(Source::Silence));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(bits(&cell(Source::Constant(bad))), want, "{bad}");
    }
}

#[test]
fn a_nan_in_the_signal_is_passed_on_and_not_kept() {
    let (node, _) = gain::<f64>(-6.0);
    let mut steps = script(1, 64, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(2, 64, Source::Constant(0.5), Source::Silence));
    let heard = samples(Instance::new(node), SHAPE, &steps);
    assert!(heard[..64].iter().all(|x| x.is_nan()));
    assert!(heard[64..].iter().all(|x| x.is_finite()));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for block in [64, 100] {
        let summary = idle_is_honest(
            || moved_every::<f32>(ChannelMap::STEREO, 5),
            SHAPE,
            config,
            &idle_script(block),
        )
        .unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
        let summary = idle_is_honest(
            || moved_every::<f64>(ChannelMap::MONO, 5),
            SHAPE,
            config,
            &idle_script(block),
        )
        .unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
    }
}

fn rendered_gain(
    node: Gain<f64>,
    tweak: impl FnMut(usize) + 'static,
    steps: &[InputBlock],
) -> Rendered {
    rendered(Instance::new(node).with_tweak(tweak), SHAPE, steps)
}

#[test]
fn a_gain_reports_idle_after_the_first_silent_block_and_is_skipped_from_the_next() {
    let (node, _) = gain::<f64>(-6.0);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered_gain(node, |_| {}, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    assert!(seen.blocks[2..].iter().flatten().all(|x| x.to_bits() == 0));
}

#[test]
fn a_gain_never_reports_idle_while_its_input_has_sound() {
    let (node, _) = gain::<f64>(-6.0);
    let seen = rendered_gain(
        node,
        |_| {},
        &script(60, 64, Source::Noise(0.5), Source::Silence),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_gain_never_reports_idle_while_its_control_input_has_sound() {
    let (node, _) = gain::<f64>(-6.0);
    let seen = rendered_gain(
        node,
        |_| {},
        &script(60, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_gain_does_not_report_idle_before_its_ramp_has_arrived() {
    // Blocks of 8 frames. The cell is written before block 2 (frame 16, a grid point), so the ramp
    // of 16 frames covers blocks 2 and 3 over a silent signal: the report comes after block 3, and
    // blocks 4 to 9 are skipped.
    let (node, controls) = gain::<f64>(0.0);
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let seen = rendered_gain(
        node,
        move |block| {
            if block == 2 {
                controls.gain.store(Db::new(-20.0));
            }
        },
        &steps,
    );
    assert_eq!((seen.reported, seen.skipped), (1, 6));
}

#[test]
fn a_gain_written_while_the_node_is_skipped_wakes_it_and_is_reached_over_silence() {
    let (node, controls) = gain::<f64>(0.0);
    let mut steps = script(2, 64, Source::Constant(1.0), Source::Silence);
    steps.extend(script(4, 64, Source::Silence, Source::Silence));
    steps.extend(script(1, 64, Source::Constant(1.0), Source::Silence));
    let seen = rendered_gain(
        node,
        move |block| {
            if block == 4 {
                controls.gain.store(Db::new(-20.0));
            }
        },
        &steps,
    );
    // The write wakes the node for block 4, whose 64 frames the ramp of 16 ends in: blocks 3 and 5
    // are skipped.
    assert_eq!(seen.skipped, 2);
    let last = &seen.blocks[6];
    assert!(
        last.iter().all(|&x| (x - 0.1).abs() <= 1e-12),
        "the ramp had not arrived: {:?}",
        &last[..4]
    );
}

#[test]
fn a_cell_written_between_blocks_off_the_grid_is_taken_at_the_next_point_at_any_block_length() {
    // Frame 40 is between the points 32 and 48: the gain moves from 1 to a tenth in the 16 frames
    // from 48, however long the block after the write is.
    for length in [8, 200] {
        let (node, controls) = gain::<f64>(0.0);
        let instance = Instance::new(node).with_tweak(move |block| {
            if block == 1 {
                controls.gain.store(Db::new(-20.0));
            }
        });
        let step = |frames| InputBlock::new(frames, Source::Constant(1.0), Source::Silence);
        let mut script = vec![step(40)];
        script.extend(vec![step(length); 200 / length]);
        // As the renderer calls it: a silent control input is marked, so the block is read once.
        let heard = rendered(instance, SHAPE, &script).blocks.concat();
        assert_eq!(heard.len(), 240);
        for (frame, &x) in heard.iter().enumerate() {
            let step = (frame + 1).saturating_sub(48).min(16) as f64;
            let want = 1.0 - 0.9 * step / 16.0;
            assert_near(
                x,
                want,
                1e-12,
                &format!("frame {frame}, blocks of {length}"),
            );
        }
    }
}

#[test]
fn a_moving_control_input_is_read_at_every_point_at_any_block_length() {
    let offsets = Source::Noise(6.0);
    for length in [40, 200] {
        let (node, _) = gain::<f64>(-20.0);
        let step = InputBlock::new(length, Source::Constant(1.0), offsets);
        let heard = samples(Instance::new(node), SHAPE, &vec![step; 800 / length]);
        // The last frame of each ramp has the amplitude of the offset at the ramp's first.
        for point in 1..800 / 16 {
            let db = -20.0 + offsets.sample_at(1, 0, 16 * point as u64);
            assert_near(
                heard[16 * point + 15],
                10f64.powf(db / 20.0),
                1e-9,
                &format!("point {point}, blocks of {length}"),
            );
        }
    }
}
