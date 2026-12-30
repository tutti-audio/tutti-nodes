//! The VBAP node: the checks every node passes, the gains for a source on a speaker and between
//! speakers, the glide, the control inputs, the refusals and idle.

use crate::support::{
    assert_near, bits, channel, checks_at_every_block, every_check, idle_script, played, rendered,
    script,
};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_spatial::{SpeakerLayout, SpreadAngle};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{Vbap, VbapControls};
use tutti_units::{Azimuth, Direction, Elevation};

/// One signal input and the bearing, height and spread control inputs.
const SHAPE: Shape = Shape::new(1, 3);

fn direction(azimuth: f64, elevation: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::new(elevation).unwrap())
}

/// Speakers at plus and minus 30 degrees.
fn stereo() -> SpeakerLayout {
    SpeakerLayout::new(&[direction(30.0, 0.0), direction(-30.0, 0.0)]).unwrap()
}

/// Speakers at 45, 135, -135 and -45 degrees.
fn quad() -> SpeakerLayout {
    SpeakerLayout::new(&[
        direction(45.0, 0.0),
        direction(135.0, 0.0),
        direction(-135.0, 0.0),
        direction(-45.0, 0.0),
    ])
    .unwrap()
}

/// Speakers on the six half axes: front, left, back, right, up, down.
fn octahedron() -> SpeakerLayout {
    SpeakerLayout::new(&[
        direction(0.0, 0.0),
        direction(90.0, 0.0),
        direction(180.0, 0.0),
        direction(-90.0, 0.0),
        direction(0.0, 90.0),
        direction(0.0, -90.0),
    ])
    .unwrap()
}

fn panner<F: Float>(layout: SpeakerLayout, direction: Direction) -> (Vbap<F>, VbapControls, usize) {
    let width = layout.len();
    let map = ChannelMap::default_for(ChannelCount::clamped(width));
    let (node, controls) = Vbap::new(layout, map, direction).unwrap();
    (node, controls, width)
}

/// A quad panner whose cells move to a new direction before every block.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls, _) = panner::<F>(quad(), direction(45.0, 0.0));
    // Spread wide where the tweak does not run, so that every speaker is given something.
    controls.spread.store(SpreadAngle::new(90.0).unwrap());
    Instance::new(node).with_tweak(move |block| {
        controls
            .azimuth
            .store(Azimuth::new([45.0, 135.0, 90.0, -170.0, 0.0][block % 5]));
        controls
            .spread
            .store(SpreadAngle::new([0.0, 60.0, 0.0, 90.0, 20.0][block % 5]).unwrap());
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
fn the_ports_are_the_source_then_the_three_inputs_then_one_output_of_the_speaker_map() {
    let (mut node, _, _) = panner::<f32>(quad(), direction(45.0, 0.0));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::MONO; 4]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::default_for(ChannelCount::clamped(4))]);
}

/// The gain on each speaker of `layout` for a source at `direction`, once the gains have arrived.
fn gains(layout: SpeakerLayout, direction: Direction) -> Vec<f64> {
    let (node, _, width) = panner::<f64>(layout, direction);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Constant(1.0), Source::Silence),
    );
    (0..width)
        .map(|c| channel(&out, 64, width, c)[200])
        .collect()
}

#[test]
fn a_source_on_a_speaker_is_that_speaker_alone() {
    assert_eq!(gains(stereo(), direction(30.0, 0.0)), [1.0, 0.0]);
    assert_eq!(gains(stereo(), direction(-30.0, 0.0)), [0.0, 1.0]);
    let want = [0.0, 1.0, 0.0, 0.0];
    for (got, want) in gains(quad(), direction(135.0, 0.0)).iter().zip(want) {
        assert_near(*got, want, 1e-12, "quad speaker 1");
    }
}

#[test]
fn a_source_half_way_between_two_speakers_is_one_over_root_two_on_each() {
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let got = gains(stereo(), direction(0.0, 0.0));
    assert_near(got[0], half, 1e-12, "front left");
    assert_near(got[1], half, 1e-12, "front right");
    let got = gains(quad(), direction(90.0, 0.0));
    assert_near(got[0], half, 1e-12, "quad speaker 0");
    assert_near(got[1], half, 1e-12, "quad speaker 1");
    assert_eq!((got[2], got[3]), (0.0, 0.0));
}

#[test]
fn a_source_between_a_stereo_pair_follows_the_tangent_law_at_unit_power() {
    // With `t = tan(bearing) / tan(30 degrees)` the gains are `(1 + t)` and `(1 - t)` over
    // `sqrt(2 (1 + t^2))`.
    for bearing in [-25.0f64, -10.0, 5.0, 10.0, 20.0] {
        let t = bearing.to_radians().tan() / 30.0f64.to_radians().tan();
        let norm = (2.0 * (1.0 + t * t)).sqrt();
        let got = gains(stereo(), direction(bearing, 0.0));
        assert_near(got[0], (1.0 + t) / norm, 1e-12, &format!("{bearing} left"));
        assert_near(got[1], (1.0 - t) / norm, 1e-12, &format!("{bearing} right"));
        assert_near(got[0] * got[0] + got[1] * got[1], 1.0, 1e-12, "power");
    }
}

#[test]
fn the_squares_of_the_gains_sum_to_one_wherever_the_source_sits_in_a_base() {
    for (azimuth, elevation) in [
        (10.0, 0.0),
        (77.0, 20.0),
        (-120.0, 45.0),
        (170.0, -30.0),
        (33.0, 80.0),
    ] {
        let got = gains(octahedron(), direction(azimuth, elevation));
        assert_near(
            got.iter().map(|g| g * g).sum(),
            1.0,
            1e-12,
            &format!("{azimuth}, {elevation}"),
        );
        assert!(got.iter().filter(|&&g| g != 0.0).count() <= 3);
    }
}

#[test]
fn a_source_at_the_middle_of_an_octant_is_one_over_root_three_on_its_three_speakers() {
    // The direction (1, 1, 1) / sqrt(3) lies between front, left and up.
    let elevation = (1.0f64 / 2.0f64.sqrt()).atan().to_degrees();
    let got = gains(octahedron(), direction(45.0, elevation));
    let third = 1.0 / 3.0f64.sqrt();
    for c in [0, 1, 4] {
        assert_near(got[c], third, 1e-12, &format!("speaker {c}"));
    }
    for c in [2, 3, 5] {
        assert!(got[c].abs() < 1e-12, "speaker {c} sounds: {}", got[c]);
    }
}

#[test]
fn a_bearing_a_turn_away_is_the_same_direction_wrapped() {
    let wrapped = gains(quad(), direction(90.0 - 360.0, 0.0));
    let plain = gains(quad(), direction(90.0, 0.0));
    for (a, b) in wrapped.iter().zip(&plain) {
        assert_near(*a, *b, 1e-12, "wrapped");
    }
}

/// A stereo panner at the front whose bearing cell moves to `azimuth` before block 1 of constant 1
/// in blocks of 32 frames, heard as the left and right streams.
fn moved_to(azimuth: f64) -> (Vec<f64>, Vec<f64>) {
    let (node, controls, _) = panner::<f64>(stereo(), direction(0.0, 0.0));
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
    (channel(&out, 32, 2, 0), channel(&out, 32, 2, 1))
}

#[test]
fn a_new_direction_is_reached_in_16_frames_in_a_straight_line_from_the_next_grid_point() {
    // From the front (one over root two on each) to the left speaker (1 and 0), written at frame 32.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let (left, right) = moved_to(30.0);
    assert!(left[..32].iter().all(|&x| x == left[0]));
    assert_near(left[0], half, 1e-12, "before");
    for i in 0..16 {
        let k = (i + 1) as f64 / 16.0;
        assert_near(
            left[32 + i],
            half + (1.0 - half) * k,
            1e-12,
            &format!("left ramp {i}"),
        );
        assert_near(
            right[32 + i],
            half * (1.0 - k),
            1e-12,
            &format!("right ramp {i}"),
        );
    }
    assert!(left[48..].iter().all(|&x| x == 1.0));
    assert!(right[48..].iter().all(|&x| x == 0.0));
}

#[test]
fn a_direction_no_base_contains_is_panned_to_the_nearest_speaker_at_full_gain() {
    // Behind a stereo pair there is no base: 150 degrees is 120 from the speaker at 30 and 180 from
    // the one at -30, and the gains come to the first from the front in a glide.
    let (left, right) = moved_to(150.0);
    assert!(left[..32].iter().all(|&x| x == left[0]));
    assert!(left[48..].iter().all(|&x| x == 1.0), "{:?}", &left[48..]);
    assert!(right[48..].iter().all(|&x| x == 0.0), "{:?}", &right[48..]);
}

#[test]
fn a_direction_nearer_the_second_speaker_is_panned_to_it() {
    // -170 degrees is 160 from the speaker at 30 (the left) and 140 from the one at -30 (the right).
    let (left, right) = moved_to(-170.0);
    assert!(left[48..].iter().all(|&x| x == 0.0), "{:?}", &left[48..]);
    assert!(right[48..].iter().all(|&x| x == 1.0), "{:?}", &right[48..]);
}

#[test]
fn a_control_input_adds_degrees_to_the_bearing() {
    // The cell at 0 and the bearing input at +30: the source is on the left speaker.
    let (node, _, _) = panner::<f64>(stereo(), direction(0.0, 0.0));
    let steps = script(4, 64, Source::Constant(1.0), Source::Silence);
    let steps: Vec<_> = steps
        .into_iter()
        .map(|s| s.with_control(0, Source::Constant(30.0)))
        .collect();
    let out = played(Instance::new(node), SHAPE, &steps);
    assert_eq!(
        (channel(&out, 64, 2, 0)[200], channel(&out, 64, 2, 1)[200]),
        (1.0, 0.0)
    );
}

#[test]
fn a_control_input_adds_degrees_to_the_height() {
    // Up 90 degrees from the front of an octahedron is the top speaker alone.
    let (node, _, _) = panner::<f64>(octahedron(), direction(0.0, 0.0));
    let steps = script(4, 64, Source::Constant(1.0), Source::Silence);
    let steps: Vec<_> = steps
        .into_iter()
        .map(|s| s.with_control(1, Source::Constant(90.0)))
        .collect();
    let out = played(Instance::new(node), SHAPE, &steps);
    for c in 0..6 {
        let want = if c == 4 { 1.0 } else { 0.0 };
        assert_near(
            channel(&out, 64, 6, c)[200],
            want,
            1e-12,
            &format!("speaker {c}"),
        );
    }
}

/// The quad's gains for a source at the front with the spread of the cell `spread` moved by
/// `input` degrees.
fn spread_front(spread: f64, input: f64) -> Vec<f64> {
    let (node, controls, width) = panner::<f64>(quad(), direction(0.0, 0.0));
    controls.spread.store(SpreadAngle::new(spread).unwrap());
    let steps: Vec<_> = script(4, 64, Source::Constant(1.0), Source::Silence)
        .into_iter()
        .map(|s| s.with_control(2, Source::Constant(input)))
        .collect();
    let out = played(Instance::new(node), SHAPE, &steps);
    (0..width)
        .map(|c| channel(&out, 64, width, c)[200])
        .collect()
}

/// A planar layout spreads a source over two virtual sources at the bearings `spread` to either
/// side. At the front of the quad and 60 degrees, each is 15 degrees into a pair at right angles,
/// so gains `cos 15` and `sin 15`, and the two halves of the power give `cos 15 / sqrt 2` on the
/// front speakers and `sin 15 / sqrt 2` on the back ones. At 90 degrees every speaker has 1/2, and
/// at 0 the source is a point on the front two.
#[test]
fn a_spread_source_at_the_front_of_a_quad_has_the_mean_power_of_its_two_virtual_sources() {
    let (near, far) = (
        15.0f64.to_radians().cos() * std::f64::consts::FRAC_1_SQRT_2,
        15.0f64.to_radians().sin() * std::f64::consts::FRAC_1_SQRT_2,
    );
    let half = std::f64::consts::FRAC_1_SQRT_2;
    for (cell, input, want) in [
        (60.0, 0.0, [near, far, far, near]),
        (90.0, 0.0, [0.5; 4]),
        (0.0, 0.0, [half, 0.0, 0.0, half]),
        // The input adds degrees, and the sum stays from 0 to 180.
        (30.0, 30.0, [near, far, far, near]),
        (60.0, -100.0, [half, 0.0, 0.0, half]),
    ] {
        let got = spread_front(cell, input);
        for (c, (got, want)) in got.iter().zip(want).enumerate() {
            assert_near(
                *got,
                want,
                1e-12,
                &format!("spread {cell}{input:+}, speaker {c}"),
            );
        }
    }
    let widest = spread_front(180.0, 0.0);
    assert_eq!(spread_front(180.0, 100.0), widest);
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _, _) = panner::<f64>(quad(), direction(100.0, 10.0));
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
fn a_map_of_another_width_than_the_layout_is_refused_where_the_node_is_built() {
    let count = Vbap::<f32>::new(quad(), ChannelMap::STEREO, direction(45.0, 0.0)).unwrap_err();
    assert_eq!((count.speakers, count.channels.count()), (4, 2));
}

#[test]
fn a_starting_direction_no_base_contains_starts_on_the_nearest_speaker() {
    let (node, _, _) = panner::<f64>(stereo(), direction(150.0, 0.0));
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(2, 32, Source::Constant(1.0), Source::Silence),
    );
    assert!(channel(&out, 32, 2, 0).iter().all(|&x| x == 1.0));
    assert!(channel(&out, 32, 2, 1).iter().all(|&x| x == 0.0));
}

/// [`moving`] with a write in every 16th block only: a write wakes the node in its block, so most
/// of each silence is skipped, with writes landing in the skips.
fn moving_sparsely<F: Float>() -> Instance<F> {
    let (node, controls, _) = panner::<F>(quad(), direction(45.0, 0.0));
    Instance::new(node).with_tweak(move |block| {
        if block % 16 == 0 {
            let value = [45.0, 135.0, 90.0, -170.0, 0.0][block / 16 % 5];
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
fn a_panner_reports_idle_after_the_first_silent_block_and_not_while_it_sounds() {
    let (node, _, _) = panner::<f64>(quad(), direction(45.0, 0.0));
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let (node, _, _) = panner::<f64>(quad(), direction(45.0, 0.0));
    let seen = rendered(
        Instance::new(node),
        SHAPE,
        &script(60, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
    // Any one control input alone keeps it from reporting, the spread's too.
    for control in 0..3 {
        let (node, _, _) = panner::<f64>(quad(), direction(45.0, 0.0));
        let steps: Vec<_> = script(60, 64, Source::Silence, Source::Silence)
            .into_iter()
            .map(|s| s.with_control(control, Source::Noise(0.1)))
            .collect();
        let seen = rendered(Instance::new(node), SHAPE, &steps);
        assert_eq!(seen.reported, 0, "control input {control}");
    }
}

#[test]
fn a_woken_panner_reports_idle_before_its_gains_have_arrived() {
    // Blocks of 8 frames. The cell is written before block 2 (frame 16, a grid point), so the ramp
    // of 16 frames has 8 left when block 2 reports over a silent signal, and blocks 3 to 9 are
    // skipped, the ramp moved on over them when the node is next called.
    let (node, controls, _) = panner::<f64>(quad(), direction(45.0, 0.0));
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.azimuth.store(Azimuth::new(-135.0));
        }
    });
    let seen = rendered(instance, SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 7));
}
