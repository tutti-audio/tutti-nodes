//! The width node: the checks every node passes, the width figures, the ramp, the control input and
//! idle.

use crate::support::{
    assert_near, bits, channel, checks_at_every_block, every_check, idle_script, played, rendered,
    script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{Width, WidthControls};
use tutti_units::StereoWidth;

/// One signal input and the width control input.
const SHAPE: Shape = Shape::new(1, 1);

/// A width at `width` and its cell.
fn width<F: Float>(width: f64) -> (Width<F>, WidthControls) {
    Width::new(StereoWidth::new(width).unwrap())
}

/// A width whose cell moves to a new value before every block.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls) = width::<F>(1.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .width
            .store(StereoWidth::new([0.0, 1.0, 2.5, 12.0, 0.5][block % 5]).unwrap());
    })
}

#[test]
fn the_width_passes_the_checks_at_f32() {
    every_check(moving::<f32>, SHAPE);
}

#[test]
fn the_width_passes_the_checks_at_f64() {
    every_check(moving::<f64>, SHAPE);
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(moving::<f32>, SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        moving::<f32>,
        moving::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

#[test]
fn the_ports_are_the_pair_then_the_width_input_then_the_pair() {
    let (mut node, _) = width::<f32>(1.0);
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

/// The two channels of a width at `width_value` for a pair of constants `left` and `right`, once it has arrived.
fn output_pair(width_value: f64, left: f64, right: f64) -> (f64, f64) {
    let (node, _) = width::<f64>(width_value);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(
            4,
            64,
            Source::Levels([left, right, 0.0, 0.0]),
            Source::Silence,
        ),
    );
    let (l, r) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    (l[200], r[200])
}

#[test]
fn a_width_of_zero_gives_two_identical_channels_the_mid() {
    let (left, right) = output_pair(0.0, 0.75, 0.25);
    assert_eq!(left.to_bits(), right.to_bits());
    assert_eq!(left, 0.5);
    let (left, right) = output_pair(0.0, 0.3, -0.7);
    assert_eq!(left.to_bits(), right.to_bits());
    assert_near(left, -0.2, 1e-15, "the mid");
}

#[test]
fn a_width_of_one_leaves_the_pair_as_it_is() {
    let (left, right) = output_pair(1.0, 0.75, 0.25);
    assert_eq!((left, right), (0.75, 0.25));
    let (left, right) = output_pair(1.0, 0.3, -0.7);
    assert_near(left, 0.3, 1e-15, "left");
    assert_near(right, -0.7, 1e-15, "right");
}

#[test]
fn a_larger_width_scales_the_side_and_keeps_the_mid() {
    // The mid 0.5 and the side 0.25 at width 2 are L' = 0.5 + 0.5 and R' = 0.5 - 0.5.
    assert_eq!(output_pair(2.0, 0.75, 0.25), (1.0, 0.0));
    let (left, right) = output_pair(12.0, 0.75, 0.25);
    assert_near((left + right) / 2.0, 0.5, 1e-15, "the mid");
    assert_near((left - right) / 2.0, 3.0, 1e-15, "the side");
}

#[test]
fn a_cell_past_the_ends_reads_as_the_nearer_end() {
    let (node, controls) = width::<f64>(1.0);
    controls.width.store(StereoWidth::MAX);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(
            4,
            64,
            Source::Levels([0.75, 0.25, 0.0, 0.0]),
            Source::Constant(5.0),
        ),
    );
    // 12 plus 5 is kept at 12: the side 0.25 times 12 is 3.
    assert_near(
        channel(&out, 64, 2, 0)[200],
        3.5,
        1e-12,
        "left at the widest",
    );
}

/// A width of 1 whose cell moves to `width_after` before block 1 of constant pairs in blocks of `block`.
fn moved_at_block(block: usize, width_after: f64) -> (Vec<f64>, Vec<f64>) {
    let (node, controls) = width::<f64>(1.0);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == 1 {
            controls.width.store(StereoWidth::new(width_after).unwrap());
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(
            4,
            block,
            Source::Levels([0.75, 0.25, 0.0, 0.0]),
            Source::Silence,
        ),
    );
    (channel(&out, block, 2, 0), channel(&out, block, 2, 1))
}

#[test]
fn a_new_width_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point() {
    // Written before the block that starts at frame 32: the width goes from 1 to 0, the side 0.25.
    let (left, right) = moved_at_block(32, 0.0);
    assert!(left[..32].iter().all(|&x| x == 0.75));
    assert!(right[..32].iter().all(|&x| x == 0.25));
    for i in 0..16 {
        let w = 1.0 - (i + 1) as f64 / 16.0;
        assert_near(
            left[32 + i],
            0.5 + w * 0.25,
            1e-12,
            &format!("left ramp frame {i}"),
        );
        assert_near(
            right[32 + i],
            0.5 - w * 0.25,
            1e-12,
            &format!("right ramp frame {i}"),
        );
    }
    assert!(left[48..].iter().all(|&x| x == 0.5));
}

#[test]
fn a_write_between_two_grid_points_is_aimed_at_the_next_one() {
    let (left, _) = moved_at_block(40, 0.0);
    assert!(left[..48].iter().all(|&x| x == 0.75));
    assert_near(left[48], 0.75 - 0.25 / 16.0, 1e-12, "first ramp frame");
    assert_eq!(left[63], 0.5);
}

#[test]
fn a_control_input_of_one_adds_one_to_the_width() {
    let (node, _) = width::<f64>(1.0);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(
            4,
            64,
            Source::Levels([0.75, 0.25, 0.0, 0.0]),
            Source::Constant(1.0),
        ),
    );
    let (left, right) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    assert_eq!((left[200], right[200]), (1.0, 0.0));
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _) = width::<f64>(1.5);
        played(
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
fn a_nan_in_the_pair_is_passed_on_and_not_kept() {
    let (node, _) = width::<f64>(2.0);
    let mut steps = script(1, 64, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(2, 64, Source::Constant(0.5), Source::Silence));
    let out = played(Instance::new(node), SHAPE, &steps);
    assert!(out[..128].iter().all(|x| x.is_nan()));
    assert!(out[128..].iter().all(|x| x.is_finite()));
}

/// [`moving`] with a write in every 16th block only: a write wakes the node in its block, so most
/// of each silence is skipped, with writes landing in the skips.
fn moving_sparsely<F: Float>() -> Instance<F> {
    let (node, controls) = width::<F>(1.0);
    Instance::new(node).with_tweak(move |block| {
        if block % 16 == 0 {
            let value = [0.0, 1.0, 2.5, 12.0, 0.5][block / 16 % 5];
            controls.width.store(StereoWidth::new(value).unwrap());
        }
    })
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for block in [64, 100] {
        let summary =
            idle_is_honest(moving_sparsely::<f32>, SHAPE, config, &idle_script(block)).unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
    }
}

#[test]
fn a_width_reports_idle_after_the_first_silent_block_and_not_while_it_sounds() {
    let (node, _) = width::<f64>(1.0);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let (node, _) = width::<f64>(1.0);
    let seen = rendered(
        Instance::new(node),
        SHAPE,
        &script(60, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_woken_width_reports_idle_before_it_has_arrived() {
    // Blocks of 8 frames, the cell written before block 2 (frame 16, a grid point): the glide of 16
    // frames has 8 left when block 2 reports over a silent pair, and blocks 3 to 9 are skipped,
    // the glide moved on over them when the node is next called.
    let (node, controls) = width::<f64>(1.0);
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.width.store(StereoWidth::MONO);
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 7));
}
