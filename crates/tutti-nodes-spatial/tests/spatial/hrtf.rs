//! The HRTF node: the checks every node passes, the responses it renders at and between measured
//! directions, the control inputs and idle.

use crate::support::{
    bits, channel, checks_at_every_block, every_check, idle_script, near, played, rendered, script,
};
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::FftFloat;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_nodes_spatial::{Hrtf, HrtfControls, HrtfMeasurement, HrtfSet};
use tutti_units::{Azimuth, Direction, Elevation, SampleRate, Samples};

/// One signal input and the bearing and height control inputs.
const SHAPE: Shape = Shape {
    signals: 1,
    controls: 2,
};

/// The measured response of the near ear at 60 degrees and of the far ear at -60 degrees.
const NEAR: [f64; 8] = [1.0, 0.5, -0.25, 0.0, 0.125, 0.0, 0.0, -0.0625];
/// The response of the other ears.
const FAR: [f64; 8] = [0.5, 0.0, 0.25, 0.125, 0.0, 0.0, 0.0625, 0.0];

fn at(azimuth: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::default())
}

/// A set of two measurements, at 60 and -60 degrees, for the rate of the tests.
pub(crate) fn set<F: Float + FftFloat>() -> Arc<HrtfSet<F>> {
    let rate = SampleRate::HZ_48000;
    let measurements = [
        HrtfMeasurement {
            direction: at(60.0),
            left: &NEAR,
            right: &FAR,
        },
        HrtfMeasurement {
            direction: at(-60.0),
            left: &FAR,
            right: &NEAR,
        },
    ];
    Arc::new(HrtfSet::new(&measurements, rate, rate, Samples::new(8)).unwrap())
}

fn hrtf<F: Float + FftFloat>(azimuth: f64) -> (Hrtf<F>, HrtfControls) {
    Hrtf::new(set::<F>(), at(azimuth))
}

/// A renderer whose bearing cell moves to a new direction before every block.
fn moving<F: Float + FftFloat>() -> Instance<F> {
    let (node, controls) = hrtf::<F>(30.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .azimuth
            .store(Azimuth::new([30.0, -30.0, 0.0, 12.0, -20.0][block % 5]));
    })
}

#[test]
fn the_renderer_passes_the_checks_at_f32() {
    every_check(moving::<f32>, SHAPE);
}

#[test]
fn the_renderer_passes_the_checks_at_f64() {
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
        1e-4,
    );
}

#[test]
fn the_ports_are_the_source_then_the_two_inputs_then_the_stereo_output() {
    let (mut node, _) = hrtf::<f32>(30.0);
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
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
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency().get().get(), 0);
}

/// The two ears for an impulse at frame 37 with the source at `azimuth`, 8 frames from it.
fn ears(azimuth: f64) -> (Vec<f64>, Vec<f64>) {
    let (node, _) = hrtf::<f64>(azimuth);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(4, 64, Source::Impulse(37), Source::Silence),
    );
    let (left, right) = (channel(&out, 64, 2, 0), channel(&out, 64, 2, 1));
    assert!(left[..37].iter().all(|&x| x.abs() < 1e-12));
    assert!(left[45..].iter().all(|&x| x.abs() < 1e-12));
    (left[37..45].to_vec(), right[37..45].to_vec())
}

fn assert_all_near(got: &[f64], want: &[f64], what: &str) {
    for (n, (g, w)) in got.iter().zip(want).enumerate() {
        near(*g, *w, 1e-12, &format!("{what}, tap {n}"));
    }
}

#[test]
fn a_source_on_a_measured_direction_is_heard_through_that_measurements_responses() {
    let (left, right) = ears(60.0);
    assert_all_near(&left, &NEAR, "left at 60");
    assert_all_near(&right, &FAR, "right at 60");
    let (left, right) = ears(-60.0);
    assert_all_near(&left, &FAR, "left at -60");
    assert_all_near(&right, &NEAR, "right at -60");
}

#[test]
fn a_source_between_two_measurements_is_the_blend_of_their_responses_by_the_tangent_law() {
    // With `t = tan(bearing) / tan(60 degrees)` the weights are `(1 + t) / 2` and `(1 - t) / 2`.
    for bearing in [0.0f64, 10.0, -20.0, 45.0] {
        let t = bearing.to_radians().tan() / 60.0f64.to_radians().tan();
        let (w30, w_30) = ((1.0 + t) / 2.0, (1.0 - t) / 2.0);
        let (left, right) = ears(bearing);
        let blend = |a: &[f64; 8], b: &[f64; 8]| -> Vec<f64> {
            a.iter().zip(b).map(|(a, b)| w30 * a + w_30 * b).collect()
        };
        assert_all_near(&left, &blend(&NEAR, &FAR), &format!("left at {bearing}"));
        assert_all_near(&right, &blend(&FAR, &NEAR), &format!("right at {bearing}"));
    }
}

#[test]
fn a_control_input_adds_degrees_to_the_bearing() {
    let (node, _) = hrtf::<f64>(0.0);
    let steps: Vec<_> = script(4, 64, Source::Impulse(37), Source::Silence)
        .into_iter()
        .map(|s| s.with_control(0, Source::Constant(60.0)))
        .collect();
    let out = played(Instance::new(node), SHAPE, &steps);
    assert_all_near(&channel(&out, 64, 2, 0)[37..45], &NEAR, "left at 0 plus 60");
}

#[test]
fn a_direction_no_base_contains_is_the_nearest_measurement() {
    // Behind the pair there is no base: 150 degrees is 90 from the measurement at 60 and 150 from
    // the one at -60, so the first (whose left ear is NEAR) takes it, from a source that was at -60
    // (whose left ear is FAR).
    let (node, controls) = hrtf::<f64>(-60.0);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == 1 {
            controls.azimuth.store(Azimuth::new(150.0));
        }
    });
    let out = played(
        instance,
        SHAPE,
        &script(3, 64, Source::Impulse(134), Source::Silence),
    );
    assert_all_near(&channel(&out, 64, 2, 0)[134..142], &NEAR, "left");
}

#[test]
fn a_starting_direction_no_base_contains_starts_on_the_nearest_measurement() {
    let (node, _) = hrtf::<f64>(150.0);
    let out = played(
        Instance::new(node),
        SHAPE,
        &script(2, 64, Source::Impulse(70), Source::Silence),
    );
    assert_all_near(&channel(&out, 64, 2, 0)[70..78], &NEAR, "left");
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let cell = |control| {
        let (node, _) = hrtf::<f64>(10.0);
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
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let summary = idle_is_honest(
        moving::<f32>,
        SHAPE,
        RenderConfig::default(),
        &idle_script(64),
    );
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

#[test]
fn a_renderer_reports_idle_once_the_response_has_rung_out_and_not_while_it_sounds() {
    // The responses are 8 frames long, a tail of 7: the first silent block of 64 is past it.
    let (node, _) = hrtf::<f64>(10.0);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(Instance::new(node), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let (node, _) = hrtf::<f64>(10.0);
    let seen = rendered(
        Instance::new(node),
        SHAPE,
        &script(60, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_nan_in_the_signal_is_passed_on_and_the_convolvers_are_cleared_after_it() {
    let (node, _) = hrtf::<f64>(10.0);
    let mut steps = script(1, 64, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(2, 64, Source::Constant(0.5), Source::Silence));
    let out = played(Instance::new(node), SHAPE, &steps);
    assert!(out[..128].iter().any(|x| x.is_nan()));
    assert!(out[128..].iter().all(|x| x.is_finite()));
}
