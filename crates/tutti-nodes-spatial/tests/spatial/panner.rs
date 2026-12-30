//! The panner node: the checks every node passes, the pan laws at stated positions, the ramp, the
//! control input and idle.

use crate::support::{
    assert_near, bits, channel, checks_at_every_block, every_check, idle_script, played, rendered,
    script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{PanLaw, Panner, PannerControls};
use tutti_units::Pan;

/// One signal input and the position control input.
const SHAPE: Shape = Shape::new(1, 1);

const LAWS: [PanLaw; 4] = [
    PanLaw::Linear,
    PanLaw::SquareRoot,
    PanLaw::Sine,
    PanLaw::Compromise,
];

/// A panner at `position` and its cell.
fn panner<F: Float>(law: PanLaw, position: f64) -> (Panner<F>, PannerControls) {
    Panner::new(law, Pan::new(position).unwrap())
}

/// A panner whose cell moves to a new position before every block, ends included.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls) = panner::<F>(PanLaw::Sine, 0.0);
    Instance::new(node).with_tweak(move |block| {
        controls.pan.store(match block % 5 {
            0 => Pan::LEFT,
            1 => Pan::RIGHT,
            n => Pan::new(0.3 * n as f64 - 0.9).unwrap(),
        });
    })
}

#[test]
fn the_panner_passes_the_checks_at_f32() {
    every_check(moving::<f32>, SHAPE);
}

#[test]
fn the_panner_passes_the_checks_at_f64() {
    every_check(moving::<f64>, SHAPE);
}

#[test]
fn the_panner_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(moving::<f32>, SHAPE);
}

#[test]
fn the_two_widths_play_the_same_panned_stream() {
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
fn the_ports_are_the_mono_source_then_the_position_input_then_the_stereo_output() {
    let (mut node, _) = panner::<f32>(PanLaw::Sine, 0.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::MONO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// The left and right feed of a panner at `position` under `law` for a constant input of 1, once
/// the gains have arrived.
fn feeds(law: PanLaw, position: f64) -> (f64, f64) {
    let (node, _) = panner::<f64>(law, position);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Constant(1.0), Source::Silence),
    );
    let (left, right) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    assert!(
        left[100..].iter().all(|&x| x == left[100]),
        "the left feed moves"
    );
    (left[100], right[100])
}

#[test]
fn the_centre_is_half_each_under_the_linear_law_which_is_6_db_down() {
    let (left, right) = feeds(PanLaw::Linear, 0.0);
    assert_near(left, 0.5, 1e-15, "left");
    assert_near(right, 0.5, 1e-15, "right");
    assert_near(20.0 * left.log10(), -6.02, 0.01, "decibels");
}

#[test]
fn the_centre_is_one_over_root_two_each_under_the_constant_power_laws_which_is_3_db_down() {
    for law in [PanLaw::SquareRoot, PanLaw::Sine] {
        let (left, right) = feeds(law, 0.0);
        assert_near(left, std::f64::consts::FRAC_1_SQRT_2, 1e-15, "left");
        assert_near(right, std::f64::consts::FRAC_1_SQRT_2, 1e-15, "right");
        assert_near(20.0 * left.log10(), -3.01, 0.01, "decibels");
    }
}

#[test]
fn the_centre_of_the_compromise_law_is_4_5_db_down() {
    // sqrt(cos(pi/4) / 2).
    let (left, right) = feeds(PanLaw::Compromise, 0.0);
    assert_near(left, 0.594_603_557_501_360_5, 1e-15, "left");
    assert_near(right, 0.594_603_557_501_360_5, 1e-15, "right");
    assert_near(20.0 * left.log10(), -4.5, 0.02, "decibels");
}

#[test]
fn a_position_of_a_half_has_the_gains_of_each_law() {
    let want = [
        (PanLaw::Linear, 0.25, 0.75),
        (PanLaw::SquareRoot, 0.5, 0.866_025_403_784_438_6),
        // cos(3 pi / 8) and sin(3 pi / 8).
        (
            PanLaw::Sine,
            0.382_683_432_365_089_8,
            0.923_879_532_511_286_7,
        ),
    ];
    for (law, left, right) in want {
        let (l, r) = feeds(law, 0.5);
        assert_near(l, left, 1e-15, &format!("{law:?} left"));
        assert_near(r, right, 1e-15, &format!("{law:?} right"));
    }
}

#[test]
fn the_gains_sum_to_one_under_the_linear_law_and_their_squares_under_the_power_laws() {
    for position in [-1.0, -0.75, -0.2, 0.0, 0.3, 0.9, 1.0] {
        let (l, r) = feeds(PanLaw::Linear, position);
        assert_near(l + r, 1.0, 1e-15, &format!("linear at {position}"));
        for law in [PanLaw::SquareRoot, PanLaw::Sine] {
            let (l, r) = feeds(law, position);
            assert_near(l * l + r * r, 1.0, 1e-15, &format!("{law:?} at {position}"));
        }
    }
}

#[test]
fn the_hard_ends_are_one_and_exact_zero_under_every_law() {
    for law in LAWS {
        let (l, r) = feeds(law, -1.0);
        assert_eq!(
            (l.to_bits(), r.to_bits()),
            (1.0f64.to_bits(), 0),
            "{law:?} left"
        );
        let (l, r) = feeds(law, 1.0);
        assert_eq!(
            (l.to_bits(), r.to_bits()),
            (0, 1.0f64.to_bits()),
            "{law:?} right"
        );
    }
}

/// A mono f64 panner at the centre under the linear law whose cell moves to `position` before block
/// `block_index` of a script of constant 1 in blocks of `block` frames, heard as the left and right streams.
fn moved_at_block(block_index: usize, block: usize, position: f64) -> (Vec<f64>, Vec<f64>) {
    let (node, controls) = panner::<f64>(PanLaw::Linear, 0.0);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == block_index {
            controls.pan.store(Pan::new(position).unwrap());
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(4, block, Source::Constant(1.0), Source::Silence),
    );
    (channel(&out, block, 2, 0), channel(&out, block, 2, 1))
}

#[test]
fn a_new_position_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point() {
    // Written before the block that starts at frame 32, a grid point: left 0.5 to 1, right 0.5 to 0.
    let (left, right) = moved_at_block(1, 32, -1.0);
    assert!(left[..32].iter().all(|&x| x == 0.5));
    assert!(right[..32].iter().all(|&x| x == 0.5));
    for i in 0..16 {
        let k = (i + 1) as f64 / 16.0;
        assert_near(
            left[32 + i],
            0.5 + 0.5 * k,
            1e-12,
            &format!("left ramp frame {i}"),
        );
        assert_near(
            right[32 + i],
            0.5 - 0.5 * k,
            1e-12,
            &format!("right ramp frame {i}"),
        );
    }
    for n in 48..128 {
        assert_eq!((left[n], right[n]), (1.0, 0.0), "frame {n} after the ramp");
    }
}

#[test]
fn a_write_between_two_grid_points_is_aimed_at_the_next_one() {
    // The block starts at frame 40; the next grid point is frame 48.
    let (left, _) = moved_at_block(1, 40, -1.0);
    assert!(left[..48].iter().all(|&x| x == 0.5));
    assert_near(left[48], 0.5 + 0.5 / 16.0, 1e-12, "first ramp frame");
    assert_near(left[63], 1.0, 1e-12, "last ramp frame");
}

#[test]
fn a_control_input_of_a_half_moves_the_position_by_a_half() {
    let (node, _) = panner::<f64>(PanLaw::Linear, 0.0);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Constant(1.0), Source::Constant(0.5)),
    );
    let (left, right) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    assert_near(left[200], 0.25, 1e-12, "left");
    assert_near(right[200], 0.75, 1e-12, "right");
}

#[test]
fn a_control_input_that_pushes_past_an_end_stays_at_the_end() {
    let (node, _) = panner::<f64>(PanLaw::Sine, 0.5);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Constant(1.0), Source::Constant(5.0)),
    );
    let (left, right) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    assert_eq!((left[200], right[200]), (0.0, 1.0));
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _) = panner::<f64>(PanLaw::Sine, -0.25);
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
fn a_nan_in_the_signal_is_passed_on_and_not_kept() {
    let (node, _) = panner::<f64>(PanLaw::Sine, 0.0);
    let mut steps = script(1, 64, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(2, 64, Source::Constant(0.5), Source::Silence));
    let out = played(Instance::new(node), SHAPE, &steps);
    assert!(out[..128].iter().all(|x| x.is_nan()));
    assert!(out[128..].iter().all(|x| x.is_finite()));
}

/// [`moving`] with a write in every 16th block only: a write wakes the node in its block, so most
/// of each silence is skipped, with writes landing in the skips.
fn moving_sparsely<F: Float>() -> Instance<F> {
    let (node, controls) = panner::<F>(PanLaw::Sine, 0.0);
    Instance::new(node).with_tweak(move |block| {
        if block % 16 == 0 {
            let value = [-1.0, 1.0, -0.3, 0.0, 0.3][block / 16 % 5];
            controls.pan.store(Pan::new(value).unwrap());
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
        let summary =
            idle_is_honest(moving_sparsely::<f64>, SHAPE, config, &idle_script(block)).unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
    }
}

#[test]
fn a_panner_reports_idle_after_the_first_silent_block_and_is_skipped_from_the_next() {
    let (node, _) = panner::<f64>(PanLaw::Sine, 0.3);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    assert!(seen.blocks[2..].iter().flatten().all(|x| x.to_bits() == 0));
}

#[test]
fn a_panner_never_reports_idle_while_its_input_or_control_input_has_sound() {
    for (signal, control) in [
        (Source::Noise(0.5), Source::Silence),
        (Source::Silence, Source::Noise(0.1)),
    ] {
        let (node, _) = panner::<f64>(PanLaw::Sine, 0.3);
        let seen = rendered(Instance::new(node), SHAPE, &script(60, 64, signal, control));
        assert_eq!((seen.reported, seen.skipped), (0, 0));
    }
}

#[test]
fn a_woken_panner_reports_idle_before_its_gains_have_arrived() {
    // Blocks of 8 frames. The cell is written before block 2 (frame 16, a grid point), so the ramp
    // of 16 frames has 8 left when block 2 reports over a silent signal, and blocks 3 to 9 are
    // skipped, the ramp moved on over them when the node is next called.
    let (node, controls) = panner::<f64>(PanLaw::Sine, 0.0);
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.pan.store(Pan::LEFT);
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 7));
}

#[test]
fn a_position_written_while_the_node_is_skipped_wakes_it_and_has_glided_when_sound_returns() {
    let (node, controls) = panner::<f64>(PanLaw::Linear, 0.0);
    let mut steps = script(2, 64, Source::Constant(1.0), Source::Silence);
    steps.extend(script(4, 64, Source::Silence, Source::Silence));
    steps.extend(script(1, 64, Source::Constant(1.0), Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 4 {
            controls.pan.store(Pan::LEFT);
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    // Block 3 and block 5 are skipped; block 4 is the write's.
    assert_eq!(seen.skipped, 2);
    let last = &seen.blocks[6];
    assert!(
        last[..64].iter().all(|&x| x == 1.0) && last[64..].iter().all(|&x| x == 0.0),
        "the ramp did not end in the block that woke the node"
    );
}
