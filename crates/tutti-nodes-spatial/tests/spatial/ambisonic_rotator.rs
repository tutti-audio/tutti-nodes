//! The ambisonic rotator node: the checks every node passes, the rotation of stated fields, the
//! energy it preserves, the glide, the control inputs and idle.

use crate::support::{
    assert_near, bits, channel, checks_at_every_block, every_check, idle_script, played, rendered,
    script,
};
use tutti_buffers::{
    AmbisonicFormat, AmbisonicNormalization, AmbisonicOrder, AmbisonicOrdering, ChannelMap, Float,
};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{AmbisonicRotator, AmbisonicRotatorControls};
use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation};

/// One signal input and the bearing, height and roll control inputs.
const SHAPE: Shape = Shape::new(1, 3);

fn order(order: u8) -> AmbisonicOrder {
    AmbisonicOrder::new(order).unwrap()
}

fn direction(azimuth: f64, elevation: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::new(elevation).unwrap())
}

/// A rotator of `format` that carries the front to `front` after `roll` degrees, and its cells.
fn rotator<F: Float>(
    format: AmbisonicFormat,
    front: Direction,
    roll: f64,
) -> (AmbisonicRotator<F>, AmbisonicRotatorControls) {
    AmbisonicRotator::new(format, front, ArcDegrees::new(roll)).unwrap()
}

/// A first-order rotator whose cells move to a new rotation before every block.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls) = rotator::<F>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0), 0.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .azimuth
            .store(Azimuth::new([0.0, 90.0, -45.0, 170.0, 30.0][block % 5]));
        controls
            .elevation
            .store(Elevation::new([0.0, 30.0, -60.0, 90.0, 10.0][block % 5]).unwrap());
        controls
            .roll
            .store(ArcDegrees::new([0.0, 45.0, 0.0, -90.0, 120.0][block % 5]));
    })
}

#[test]
fn the_rotator_passes_the_checks_at_f32() {
    every_check(moving::<f32>, SHAPE);
}

#[test]
fn the_rotator_passes_the_checks_at_f64() {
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
fn the_ports_are_the_field_then_the_three_inputs_then_the_field() {
    let format = AmbisonicFormat::ambix(order(2));
    let (mut node, _) = rotator::<f32>(format, direction(0.0, 0.0), 0.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    let field = ChannelMap::Ambisonic(format);
    assert_eq!(
        inputs,
        [field, ChannelMap::MONO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [field]);
}

/// The four channels of a first-order field `input` after a rotator at `front` and `roll` has
/// arrived.
fn turned(front: Direction, roll: f64, input: [f64; 4]) -> Vec<f64> {
    let (node, _) = rotator::<f64>(AmbisonicFormat::ambix(order(1)), front, roll);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Levels(input), Source::Silence),
    );
    (0..4).map(|c| channel(&out, 64, 4, c)[200]).collect()
}

fn assert_all_near(got: &[f64], want: &[f64], what: &str) {
    for (c, (g, w)) in got.iter().zip(want).enumerate() {
        assert_near(*g, *w, 1e-12, &format!("{what}, channel {c}"));
    }
}

#[test]
fn a_quarter_turn_of_the_front_carries_a_source_ahead_to_the_left() {
    // `w y z x`: a source ahead is `[1, 0, 0, 1]`, one on the left `[1, 1, 0, 0]`.
    let got = turned(direction(90.0, 0.0), 0.0, [1.0, 0.0, 0.0, 1.0]);
    assert_all_near(&got, &[1.0, 1.0, 0.0, 0.0], "ahead to the left");
}

#[test]
fn a_turn_of_the_front_along_the_horizon_by_t_carries_a_source_at_a_bearing_to_that_bearing_plus_t()
{
    // A source at 30 degrees, turned by 60: `[1, sin 30, 0, cos 30]` to `[1, sin 90, 0, cos 90]`.
    let (s, c) = (30.0f64.to_radians().sin(), 30.0f64.to_radians().cos());
    let got = turned(direction(60.0, 0.0), 0.0, [1.0, s, 0.0, c]);
    assert_all_near(&got, &[1.0, 1.0, 0.0, 0.0], "30 plus 60");
}

#[test]
fn raising_the_front_to_the_top_carries_a_source_ahead_up() {
    let got = turned(direction(0.0, 90.0), 0.0, [1.0, 0.0, 0.0, 1.0]);
    assert_all_near(&got, &[1.0, 0.0, 1.0, 0.0], "ahead to the top");
}

#[test]
fn a_roll_of_90_degrees_about_the_front_carries_a_source_on_the_left_up() {
    // The roll is positive from the left toward the top, and the front stays where it is.
    let got = turned(direction(0.0, 0.0), 90.0, [1.0, 1.0, 0.0, 0.0]);
    assert_all_near(&got, &[1.0, 0.0, 1.0, 0.0], "left to up");
    let got = turned(direction(0.0, 0.0), 90.0, [1.0, 0.0, 0.0, 1.0]);
    assert_all_near(&got, &[1.0, 0.0, 0.0, 1.0], "ahead stays");
}

/// A roll of `t` carries a source on the left, `[w 1, y 1, z 0, x 0]`, to `y = cos t, z = sin t`,
/// whether `t` is the cell's, a control input's or the sum of the two, and a turn less is
/// the same roll.
#[test]
fn a_roll_of_30_degrees_leaves_cos_30_on_the_left_and_sin_30_up() {
    let (s, c) = (30.0f64.to_radians().sin(), 30.0f64.to_radians().cos());
    let want = [1.0, c, s, 0.0];
    for roll in [30.0, -330.0] {
        let got = turned(direction(0.0, 0.0), roll, [1.0, 1.0, 0.0, 0.0]);
        assert_all_near(&got, &want, &format!("cell {roll}"));
    }
    for (cell, input) in [(0.0, 30.0), (75.0, -45.0)] {
        let (node, _) = rotator::<f64>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0), cell);
        let steps: Vec<_> = script(4, 64, Source::Levels([1.0, 1.0, 0.0, 0.0]), Source::Silence)
            .into_iter()
            .map(|s| s.with_control(2, Source::Constant(input)))
            .collect();
        let out = played(Instance::new(node), SHAPE, &steps);
        let got: Vec<f64> = (0..4).map(|c| channel(&out, 64, 4, c)[200]).collect();
        assert_all_near(&got, &want, &format!("cell {cell} and input {input}"));
    }
}

#[test]
fn the_omnidirectional_channel_is_never_changed() {
    for (front, roll) in [
        (direction(40.0, 25.0), 70.0),
        (direction(-100.0, -60.0), -20.0),
    ] {
        let got = turned(front, roll, [0.7, 0.0, 0.0, 0.0]);
        assert_all_near(&got, &[0.7, 0.0, 0.0, 0.0], "w");
    }
}

#[test]
fn second_order_follows_the_turn_of_the_front_along_the_horizon() {
    // A turn by t takes the harmonics of bearing phi to those of phi + t. In ACN order 4 and 8 are
    // the sin(2 phi) and cos(2 phi) terms and 5 and 7 the sin(phi) and cos(phi) ones, 1 and 3 the
    // sin(phi) and cos(phi) of degree 1, so the field `a` becomes: 1: cos t a1 + sin t a3;
    // 3: cos t a3 - sin t a1; 4: sin 2t a8 + cos 2t a4; 8: cos 2t a8 - sin 2t a4;
    // 5: cos t a5 + sin t a7; 7: cos t a7 - sin t a5; the others stay.
    let t = 40.0f64.to_radians();
    let (node, _) = rotator::<f64>(AmbisonicFormat::ambix(order(2)), direction(40.0, 0.0), 0.0);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Noise(0.5), Source::Silence),
    );
    let input = |c: usize, frame: usize| Source::Noise(0.5).sample_at(0, c, frame as u64);
    let channels: Vec<Vec<f64>> = (0..9).map(|c| channel(&out, 64, 9, c)).collect();
    for frame in 100..256 {
        let a: Vec<f64> = (0..9).map(|c| input(c, frame)).collect();
        let want = [
            a[0],
            t.cos() * a[1] + t.sin() * a[3],
            a[2],
            t.cos() * a[3] - t.sin() * a[1],
            (2.0 * t).sin() * a[8] + (2.0 * t).cos() * a[4],
            t.cos() * a[5] + t.sin() * a[7],
            a[6],
            t.cos() * a[7] - t.sin() * a[5],
            (2.0 * t).cos() * a[8] - (2.0 * t).sin() * a[4],
        ];
        for (stream, w) in channels.iter().zip(want) {
            assert_near(stream[frame], w, 1e-12, &format!("frame {frame}"));
        }
    }
}

#[test]
fn a_rotation_keeps_the_energy_of_every_degree_in_every_frame() {
    let format = AmbisonicFormat::ambix(order(3));
    let (node, _) = rotator::<f64>(format, direction(40.0, 25.0), 70.0);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Noise(0.5), Source::Silence),
    );
    let channels: Vec<Vec<f64>> = (0..16).map(|c| channel(&out, 64, 16, c)).collect();
    for frame in 0..256 {
        for degree in 0..4usize {
            let range = degree * degree..(degree + 1) * (degree + 1);
            let heard: f64 = channels[range.clone()]
                .iter()
                .map(|s| s[frame].powi(2))
                .sum();
            let sent: f64 = range
                .map(|c| Source::Noise(0.5).sample_at(0, c, frame as u64).powi(2))
                .sum();
            assert_near(
                heard,
                sent,
                1e-12,
                &format!("degree {degree} frame {frame}"),
            );
        }
    }
}

#[test]
fn a_glide_blends_the_two_matrices_so_the_energy_dips_between_and_returns_after() {
    // An order-1 field ahead, the front written to the left at frame 32: the field is
    // `(1 - k) [1, 0, 0, 1] + k [1, 1, 0, 0]` at step `k / 16`, of energy `1 + (1 - k)^2 + k^2`.
    let (node, controls) =
        rotator::<f64>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0), 0.0);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == 1 {
            controls.azimuth.store(Azimuth::new(90.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(4, 32, Source::Levels([1.0, 0.0, 0.0, 1.0]), Source::Silence),
    );
    let field: Vec<Vec<f64>> = (0..4).map(|c| channel(&out, 32, 4, c)).collect();
    assert!(field[1][..32].iter().all(|&y| y == 0.0));
    for i in 0..16 {
        let k = (i + 1) as f64 / 16.0;
        assert_near(field[1][32 + i], k, 1e-12, &format!("y {i}"));
        assert_near(field[3][32 + i], 1.0 - k, 1e-12, &format!("x {i}"));
    }
    let energy = |frame: usize| (1..4).map(|c| field[c][frame].powi(2)).sum::<f64>();
    assert_near(
        energy(32 + 7),
        (0.5f64).powi(2) * 2.0,
        1e-12,
        "the middle of the glide",
    );
    assert!(energy(32 + 7) < 1.0);
    assert_near(energy(60), 1.0, 1e-12, "after the glide");
}

#[test]
fn a_control_input_adds_degrees_to_the_bearing_the_height_and_the_roll() {
    let format = AmbisonicFormat::ambix(order(1));
    for (port, input, want) in [
        (0, [1.0, 0.0, 0.0, 1.0], [1.0, 1.0, 0.0, 0.0]),
        (1, [1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 1.0, 0.0]),
        (2, [1.0, 1.0, 0.0, 0.0], [1.0, 0.0, 1.0, 0.0]),
    ] {
        let (node, _) = rotator::<f64>(format, direction(0.0, 0.0), 0.0);
        let steps: Vec<_> = script(4, 64, Source::Levels(input), Source::Silence)
            .into_iter()
            .map(|s| s.with_control(port, Source::Constant(90.0)))
            .collect();
        let out = played(Instance::new(node), SHAPE, &steps);
        let got: Vec<f64> = (0..4).map(|c| channel(&out, 64, 4, c)[200]).collect();
        assert_all_near(&got, &want, &format!("port {port}"));
    }
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _) =
            rotator::<f64>(AmbisonicFormat::ambix(order(1)), direction(20.0, 10.0), 5.0);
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
fn a_format_that_is_not_acn_with_sn3d_or_n3d_is_refused_where_the_node_is_built() {
    let front = direction(0.0, 0.0);
    let fuma = AmbisonicFormat::fuma(order(1)).unwrap();
    assert!(AmbisonicRotator::<f32>::new(fuma, front, ArcDegrees::new(0.0)).is_err());
    let max_n = AmbisonicFormat::new(
        order(1),
        AmbisonicOrdering::Acn,
        AmbisonicNormalization::MaxN,
    )
    .unwrap();
    assert!(AmbisonicRotator::<f32>::new(max_n, front, ArcDegrees::new(0.0)).is_err());
    let n3d = AmbisonicFormat::new(
        order(1),
        AmbisonicOrdering::Acn,
        AmbisonicNormalization::N3d,
    )
    .unwrap();
    assert!(AmbisonicRotator::<f32>::new(n3d, front, ArcDegrees::new(0.0)).is_ok());
}

#[test]
fn the_same_rotation_turns_an_n3d_field_as_it_turns_an_sn3d_one() {
    let n3d = AmbisonicFormat::new(
        order(1),
        AmbisonicOrdering::Acn,
        AmbisonicNormalization::N3d,
    )
    .unwrap();
    let (node, _) = rotator::<f64>(n3d, direction(90.0, 0.0), 0.0);
    // Ahead in N3D is `[1, 0, 0, sqrt 3]`; on the left `[1, sqrt 3, 0, 0]`.
    let root = 3.0f64.sqrt();
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(
            4,
            64,
            Source::Levels([1.0, 0.0, 0.0, root]),
            Source::Silence,
        ),
    );
    let got: Vec<f64> = (0..4).map(|c| channel(&out, 64, 4, c)[200]).collect();
    assert_all_near(&got, &[1.0, root, 0.0, 0.0], "n3d");
}

/// [`moving`] with a write in every 16th block only: a write wakes the node in its block, so most
/// of each silence is skipped, with writes landing in the skips.
fn moving_sparsely<F: Float>() -> Instance<F> {
    let (node, controls) = rotator::<F>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0), 0.0);
    Instance::new(node).with_tweak(move |block| {
        if block % 16 == 0 {
            let value = [0.0, 90.0, -45.0, 170.0, 30.0][block / 16 % 5];
            controls.azimuth.store(Azimuth::new(value));
        }
    })
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let summary = idle_is_honest(
        moving_sparsely::<f32>,
        SHAPE,
        RenderConfig::default(),
        &idle_script(64),
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

#[test]
fn a_rotator_reports_idle_after_the_first_silent_block_and_not_while_it_sounds() {
    let format = AmbisonicFormat::ambix(order(1));
    let (node, _) = rotator::<f64>(format, direction(10.0, 0.0), 0.0);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let (node, _) = rotator::<f64>(format, direction(10.0, 0.0), 0.0);
    let seen = rendered(
        Instance::new(node),
        SHAPE,
        &script(60, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_woken_rotator_reports_idle_before_it_has_arrived() {
    // Blocks of 8 frames, the cell written before block 2 (frame 16, a grid point): the glide of
    // 16 frames has 8 left when block 2 reports over a silent signal, and blocks 3 to 9 are
    // skipped, the glide moved on over them when the node is next called.
    let (node, controls) =
        rotator::<f64>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0), 0.0);
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.azimuth.store(Azimuth::new(90.0));
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 7));
}
