//! The DC blocker `(1 - z^-1) / (1 - R z^-1)`, `R = exp(-2 pi corner / rate)`: zero gain at DC, a
//! constant input that decays as `R^n` and `2 |sin(w / 2)| / sqrt(1 - 2 R cos w + R^2)` at `w`
//! radians a frame.

use crate::common::{
    Checks, RATE, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest_after, samples,
};
use std::f64::consts::TAU;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Instance, Shape, Source, Step};
use tutti_nodes_filter::{DcBlocker, DcBlockerControls};
use tutti_units::Hz;

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 1,
};

fn blocker<F: Float>(map: ChannelMap, corner: f64) -> (DcBlocker<F>, DcBlockerControls) {
    DcBlocker::new(map, Hz::new(corner))
}

fn pole(corner: f64) -> f64 {
    (-TAU * corner / RATE).exp()
}

/// The gain of the blocker of `corner` at `hz`.
fn analytic(corner: f64, hz: f64) -> f64 {
    let (r, w) = (pole(corner), TAU * hz / RATE);
    2.0 * (w / 2.0).sin().abs() / (1.0 - 2.0 * r * w.cos() + r * r).sqrt()
}

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    moving_every(map, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(map: ChannelMap, blocks: usize) -> Instance<F> {
    let (node, controls) = blocker::<F>(map, 100.0);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        controls
            .corner
            .store(Hz::new(50.0 + 25.0 * (block % 7) as f64));
    })
}

#[test]
fn the_ports_are_the_signal_then_the_corner_input() {
    let (mut node, _) = blocker::<f32>(ChannelMap::STEREO, 20.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(inputs, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(SHAPE.signals + SHAPE.controls, inputs.len());
}

#[test]
fn the_blocker_passes_the_checks_at_both_widths_mono_and_stereo() {
    every_check_at_both_widths(SHAPE, Checks::ALL, moving::<f32>, moving::<f64>);
}

#[test]
fn the_idle_reports_are_honest() {
    // A move that shortens the tail starts the count again, so the cells move 100 blocks apart,
    // longer than the ring-out.
    idle_reports_are_honest_after(
        || moving_every::<f32>(ChannelMap::STEREO, 100),
        SHAPE,
        64,
        200,
    );
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        1e-5,
    );
}

#[test]
fn the_gain_at_dc_is_zero() {
    for corner in [20.0, 100.0, 400.0] {
        assert_near(
            at_rest(blocker::<f64>(ChannelMap::MONO, corner).0, SHAPE),
            0.0,
            1e-9,
            &format!("gain at DC with a corner of {corner} Hz"),
        );
    }
}

#[test]
fn a_constant_input_decays_as_the_pole_to_the_frame() {
    let script = vec![Step::new(480, Source::Constant(1.0), Source::Silence); 4];
    let out = samples(blocker::<f64>(ChannelMap::MONO, 100.0).0, SHAPE, &script);
    for n in [0, 1, 480, 1_000] {
        assert_near(
            out[n],
            pole(100.0).powi(n as i32),
            1e-9,
            &format!("frame {n}"),
        );
    }
}

#[test]
fn the_gain_follows_the_analytic_response() {
    for corner in [20.0, 100.0] {
        for hz in [50.0, 100.0, 1_000.0, 10_000.0] {
            assert_near(
                gain_at(blocker::<f64>(ChannelMap::MONO, corner).0, SHAPE, hz, &[]),
                analytic(corner, hz),
                1e-6,
                &format!("corner {corner} Hz at {hz} Hz"),
            );
        }
    }
}

#[test]
fn a_corner_control_input_of_one_octave_doubles_the_corner() {
    assert_near(
        gain_at(
            blocker::<f64>(ChannelMap::MONO, 100.0).0,
            SHAPE,
            100.0,
            &[(0, Source::Constant(1.0))],
        ),
        analytic(200.0, 100.0),
        1e-6,
        "gain at 100 Hz",
    );
}

#[test]
fn a_corner_below_the_lowest_reads_as_the_lowest() {
    assert_near(
        gain_at(blocker::<f64>(ChannelMap::MONO, 1.0).0, SHAPE, 50.0, &[]),
        analytic(20.0, 50.0),
        1e-6,
        "gain at 50 Hz",
    );
}
