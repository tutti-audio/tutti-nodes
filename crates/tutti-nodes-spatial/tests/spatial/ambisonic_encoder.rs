//! The ambisonic encoder node: the checks every node passes, the coefficients of stated directions
//! in AmbiX's order and scalings, the glide, the control inputs and idle.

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
use tutti_nodes_spatial::{AmbisonicEncoder, AmbisonicEncoderControls};
use tutti_units::{Azimuth, Direction, Elevation};

/// One signal input and the bearing and height control inputs.
const SHAPE: Shape = Shape::new(1, 2);

fn order(order: u8) -> AmbisonicOrder {
    AmbisonicOrder::new(order).unwrap()
}

fn direction(azimuth: f64, elevation: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::new(elevation).unwrap())
}

/// An encoder of `format` at `direction` and its cells.
fn encoder<F: Float>(
    format: AmbisonicFormat,
    direction: Direction,
) -> (AmbisonicEncoder<F>, AmbisonicEncoderControls) {
    AmbisonicEncoder::new(format, direction).unwrap()
}

/// A second-order encoder whose cells move to a new direction before every block.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls) = encoder::<F>(AmbisonicFormat::ambix(order(2)), direction(0.0, 0.0));
    Instance::new(node).with_tweak(move |block| {
        controls
            .azimuth
            .store(Azimuth::new([0.0, 90.0, -45.0, 170.0, 30.0][block % 5]));
        controls
            .elevation
            .store(Elevation::new([0.0, 30.0, -60.0, 90.0, 10.0][block % 5]).unwrap());
    })
}

#[test]
fn the_encoder_passes_the_checks_at_f32() {
    every_check(moving::<f32>, SHAPE);
}

#[test]
fn the_encoder_passes_the_checks_at_f64() {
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
fn the_ports_are_the_source_then_the_two_inputs_then_the_field() {
    let format = AmbisonicFormat::ambix(order(3));
    let (mut node, _) = encoder::<f32>(format, direction(0.0, 0.0));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(
        inputs,
        [ChannelMap::MONO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::Ambisonic(format)]);
    assert_eq!(outputs[0].channels().count(), 16);
}

/// The channels of a source of 1 at `direction` in `format`, once the coefficients have arrived.
fn coefficients(format: AmbisonicFormat, direction: Direction) -> Vec<f64> {
    let (node, _) = encoder::<f64>(format, direction);
    let width = format.channels().count();
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Constant(1.0), Source::Silence),
    );
    (0..width)
        .map(|c| {
            let plane = channel(&out, 64, width, c);
            assert!(plane[100..].iter().all(|&x| x == plane[100]));
            plane[100]
        })
        .collect()
}

fn assert_all_near(got: &[f64], want: &[f64], what: &str) {
    assert_eq!(got.len(), want.len());
    for (c, (g, w)) in got.iter().zip(want).enumerate() {
        assert_near(*g, *w, 1e-12, &format!("{what}, channel {c}"));
    }
}

#[test]
fn first_order_is_one_y_z_x_for_a_source_at_the_front_left_up_and_back() {
    // AmbiX (Nachbar et al. 2011): ACN order W, Y, Z, X; Y = sin(az) cos(el), Z = sin(el),
    // X = cos(az) cos(el).
    let format = AmbisonicFormat::ambix(order(1));
    assert_all_near(
        &coefficients(format, direction(0.0, 0.0)),
        &[1.0, 0.0, 0.0, 1.0],
        "front",
    );
    assert_all_near(
        &coefficients(format, direction(90.0, 0.0)),
        &[1.0, 1.0, 0.0, 0.0],
        "left",
    );
    assert_all_near(
        &coefficients(format, direction(0.0, 90.0)),
        &[1.0, 0.0, 1.0, 0.0],
        "up",
    );
    assert_all_near(
        &coefficients(format, direction(180.0, 0.0)),
        &[1.0, 0.0, 0.0, -1.0],
        "back",
    );
    assert_all_near(
        &coefficients(format, direction(-90.0, 0.0)),
        &[1.0, -1.0, 0.0, 0.0],
        "right",
    );
    assert_all_near(
        &coefficients(format, direction(0.0, -90.0)),
        &[1.0, 0.0, -1.0, 0.0],
        "down",
    );
}

#[test]
fn first_order_at_45_degrees_is_the_sine_and_cosine_of_the_bearing_times_the_cosine_of_the_height()
{
    let format = AmbisonicFormat::ambix(order(1));
    let half = std::f64::consts::FRAC_1_SQRT_2;
    assert_all_near(
        &coefficients(format, direction(45.0, 0.0)),
        &[1.0, half, 0.0, half],
        "45, 0",
    );
    // The middle of an octant: y = z = x = 1 / sqrt(3).
    let elevation = (1.0f64 / 2.0f64.sqrt()).atan().to_degrees();
    let third = 1.0 / 3.0f64.sqrt();
    assert_all_near(
        &coefficients(format, direction(45.0, elevation)),
        &[1.0, third, third, third],
        "octant",
    );
}

#[test]
fn second_order_is_the_ambix_table_at_the_front_left_and_up() {
    // The SN3D harmonics of degree 2 in ACN order 4..8 (AmbiX, Table 1):
    // sqrt(3)/2 sin(2 az) cos^2(el), sqrt(3)/2 sin(az) sin(2 el), (3 sin^2(el) - 1) / 2,
    // sqrt(3)/2 cos(az) sin(2 el), sqrt(3)/2 cos(2 az) cos^2(el).
    let format = AmbisonicFormat::ambix(order(2));
    let r = 3.0f64.sqrt() / 2.0;
    assert_all_near(
        &coefficients(format, direction(0.0, 0.0)),
        &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0, -0.5, 0.0, r],
        "front",
    );
    assert_all_near(
        &coefficients(format, direction(90.0, 0.0)),
        &[1.0, 1.0, 0.0, 0.0, 0.0, 0.0, -0.5, 0.0, -r],
        "left",
    );
    assert_all_near(
        &coefficients(format, direction(0.0, 90.0)),
        &[1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        "up",
    );
    // 45 degrees of bearing: sin(2 az) is 1 and cos(2 az) is 0.
    assert_all_near(
        &coefficients(format, direction(45.0, 0.0))[4..],
        &[r, 0.0, -0.5, 0.0, 0.0],
        "45",
    );
}

#[test]
fn n3d_is_sn3d_times_the_root_of_two_n_plus_one_in_degree_n() {
    let n3d = AmbisonicFormat::new(
        order(2),
        AmbisonicOrdering::Acn,
        AmbisonicNormalization::N3d,
    )
    .unwrap();
    let sn3d = AmbisonicFormat::ambix(order(2));
    let direction = direction(33.0, 21.0);
    let (n, s) = (coefficients(n3d, direction), coefficients(sn3d, direction));
    let degree = |c: usize| {
        if c == 0 {
            0
        } else if c < 4 {
            1
        } else {
            2
        }
    };
    for c in 0..9 {
        let factor = f64::from(2 * degree(c) + 1).sqrt();
        assert_near(n[c], s[c] * factor, 1e-12, &format!("channel {c}"));
    }
    assert_near(
        n[1],
        3.0f64.sqrt() * (33.0f64.to_radians().sin() * 21.0f64.to_radians().cos()),
        1e-12,
        "y",
    );
}

#[test]
fn a_format_that_is_not_acn_with_sn3d_or_n3d_is_refused_where_the_node_is_built() {
    let fuma = AmbisonicFormat::fuma(order(1)).unwrap();
    assert!(AmbisonicEncoder::<f32>::new(fuma, direction(0.0, 0.0)).is_err());
    let max_n = AmbisonicFormat::new(
        order(1),
        AmbisonicOrdering::Acn,
        AmbisonicNormalization::MaxN,
    )
    .unwrap();
    assert!(AmbisonicEncoder::<f32>::new(max_n, direction(0.0, 0.0)).is_err());
}

#[test]
fn a_direction_with_a_nan_bearing_is_refused_where_the_node_is_built() {
    let format = AmbisonicFormat::ambix(order(1));
    assert!(AmbisonicEncoder::<f32>::new(format, direction(f64::NAN, 0.0)).is_err());
}

/// An order-1 encoder at the front whose bearing cell moves to `azimuth` before block 1 of constant
/// 1 in blocks of 32 frames, heard as the four channels.
fn moved_to(azimuth: f64) -> Vec<Vec<f64>> {
    let (node, controls) = encoder::<f64>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0));
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == 1 {
            controls.azimuth.store(Azimuth::new(azimuth));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(4, 32, Source::Constant(1.0), Source::Silence),
    );
    (0..4).map(|c| channel(&out, 32, 4, c)).collect()
}

#[test]
fn a_new_direction_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point() {
    // From the front to the left, written at frame 32: y goes 0 to 1 and x 1 to 0.
    let field = moved_to(90.0);
    assert!(field[1][..32].iter().all(|&y| y == 0.0));
    for i in 0..16 {
        let k = (i + 1) as f64 / 16.0;
        assert_near(field[1][32 + i], k, 1e-12, &format!("y ramp {i}"));
        assert_near(field[3][32 + i], 1.0 - k, 1e-12, &format!("x ramp {i}"));
        assert_eq!(field[0][32 + i], 1.0, "w stays");
    }
    assert!(field[1][48..].iter().all(|&y| y == 1.0));
    assert!(field[3][48..].iter().all(|&x| x.abs() < 1e-12));
}

#[test]
fn a_control_input_adds_degrees_to_the_bearing_and_to_the_height() {
    let format = AmbisonicFormat::ambix(order(1));
    let (node, _) = encoder::<f64>(format, direction(0.0, 0.0));
    let steps: Vec<_> = script(4, 64, Source::Constant(1.0), Source::Silence)
        .into_iter()
        .map(|s| s.with_control(0, Source::Constant(90.0)))
        .collect();
    let out = played(Instance::new(node), SHAPE, &steps);
    let got: Vec<f64> = (0..4).map(|c| channel(&out, 64, 4, c)[200]).collect();
    assert_all_near(&got, &[1.0, 1.0, 0.0, 0.0], "bearing +90");
    let (node, _) = encoder::<f64>(format, direction(0.0, 0.0));
    let steps: Vec<_> = script(4, 64, Source::Constant(1.0), Source::Silence)
        .into_iter()
        .map(|s| s.with_control(1, Source::Constant(90.0)))
        .collect();
    let out = played(Instance::new(node), SHAPE, &steps);
    let got: Vec<f64> = (0..4).map(|c| channel(&out, 64, 4, c)[200]).collect();
    assert_all_near(&got, &[1.0, 0.0, 1.0, 0.0], "height +90");
}

#[test]
fn a_bearing_a_turn_away_is_the_same_direction() {
    let format = AmbisonicFormat::ambix(order(2));
    assert_all_near(
        &coefficients(format, direction(-270.0, 0.0)),
        &coefficients(format, direction(90.0, 0.0)),
        "wrapped",
    );
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _) = encoder::<f64>(AmbisonicFormat::ambix(order(1)), direction(20.0, 10.0));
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

/// [`moving`] with a write in every 16th block only: a write wakes the node in its block, so most
/// of each silence is skipped, with writes landing in the skips.
fn moving_sparsely<F: Float>() -> Instance<F> {
    let (node, controls) = encoder::<F>(AmbisonicFormat::ambix(order(2)), direction(0.0, 0.0));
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
fn an_encoder_reports_idle_after_the_first_silent_block_and_not_while_it_sounds() {
    let format = AmbisonicFormat::ambix(order(1));
    let (node, _) = encoder::<f64>(format, direction(10.0, 0.0));
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let (node, _) = encoder::<f64>(format, direction(10.0, 0.0));
    let seen = rendered(
        Instance::new(node),
        SHAPE,
        &script(60, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_woken_encoder_reports_idle_before_its_coefficients_have_arrived() {
    // Blocks of 8 frames, the cell written before block 2 (frame 16, a grid point): the glide of
    // 16 frames has 8 left when block 2 reports over a silent signal, and blocks 3 to 9 are
    // skipped, the glide moved on over them when the node is next called.
    let (node, controls) = encoder::<f64>(AmbisonicFormat::ambix(order(1)), direction(0.0, 0.0));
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
