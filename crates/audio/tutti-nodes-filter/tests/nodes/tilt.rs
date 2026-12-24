//! The tilt equalizer: the analog shelf `(A s + 1) / (s + A)` in `s / wc`, `A = 10^(gain / 40)`,
//! whose gain is `-gain / 2` dB at DC, 0 dB at the centre and `+gain / 2` dB at Nyquist.

use crate::common::{
    Checks, RATE, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest,
};
use std::f64::consts::PI;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Instance, Shape, Source, Step};
use tutti_nodes_filter::{Tilt, TiltControls};
use tutti_units::{Db, Hz};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 2,
};

fn amplitude_of(db: f64) -> f64 {
    Db::new(db).to_amplitude().get()
}

fn tilt<F: Float>(map: ChannelMap, gain: f64) -> (Tilt<F>, TiltControls) {
    Tilt::new(map, Hz::new(1_000.0), Db::new(gain))
}

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    moved_every(map, 1)
}

/// [`moving`] with its cells moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, every: usize) -> Instance<F> {
    let (node, controls) = tilt::<F>(map, 6.0);
    Instance::new(node).with_tweak(move |block| {
        let block = block / every;
        controls
            .centre
            .store(Hz::new(500.0 + 250.0 * (block % 7) as f64));
        controls
            .gain
            .store(Db::new(-6.0 + 3.0 * (block % 5) as f64));
    })
}

#[test]
fn the_ports_are_the_signal_then_the_centre_and_gain_inputs() {
    let (mut node, _) = tilt::<f32>(ChannelMap::STEREO, 6.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(
        inputs,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(SHAPE.signals + SHAPE.controls, inputs.len());
}

#[test]
fn the_tilt_passes_the_checks_at_both_widths_mono_and_stereo() {
    every_check_at_both_widths(SHAPE, Checks::ALL, moving::<f32>, moving::<f64>);
}

#[test]
fn the_idle_reports_are_honest() {
    idle_reports_are_honest(|| moved_every::<f32>(ChannelMap::STEREO, 5), SHAPE, 64);
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        1e-4,
    );
}

#[test]
fn a_tilt_has_gain_one_at_the_centre_and_minus_half_its_decibels_at_dc() {
    for gain in [-12.0, 6.0, 12.0] {
        assert_near(
            gain_at(tilt::<f64>(ChannelMap::MONO, gain).0, SHAPE, 1_000.0, &[]),
            1.0,
            1e-6,
            &format!("gain at the centre at {gain} dB"),
        );
        assert_near(
            at_rest(tilt::<f64>(ChannelMap::MONO, gain).0, SHAPE),
            amplitude_of(-gain / 2.0),
            1e-9,
            &format!("gain at DC at {gain} dB"),
        );
    }
}

#[test]
fn a_tilt_has_the_warped_prototype_gain_at_10_khz() {
    // The prototype `(A s + 1) / (s + A)` at `s = j w`, where the bilinear map puts the analog
    // frequency `w` at `tan(pi f / rate) / tan(pi centre / rate)`.
    let a = amplitude_of(12.0 / 2.0);
    let w = (PI * 10_000.0 / RATE).tan() / (PI * 1_000.0 / RATE).tan();
    let want = (1.0 + a * a * w * w).sqrt() / (a * a + w * w).sqrt();
    assert_near(
        gain_at(tilt::<f64>(ChannelMap::MONO, 12.0).0, SHAPE, 10_000.0, &[]),
        want,
        1e-6,
        "gain at 10 kHz",
    );
}

#[test]
fn a_gain_of_zero_decibels_is_the_identity() {
    assert_near(
        gain_at(tilt::<f64>(ChannelMap::MONO, 0.0).0, SHAPE, 5_000.0, &[]),
        1.0,
        1e-9,
        "gain at 5 kHz",
    );
}

#[test]
fn a_gain_control_input_adds_its_decibels_to_the_cell() {
    // A cell of 6 dB and an input of +6 dB is a tilt of 12 dB: 6 dB down at DC.
    let wired = crate::common::samples(
        tilt::<f64>(ChannelMap::MONO, 6.0).0,
        SHAPE,
        &vec![
            Step::new(480, Source::Constant(1.0), Source::Silence)
                .with_control(1, Source::Constant(6.0));
            48
        ],
    );
    assert_near(
        *wired.last().unwrap(),
        amplitude_of(-6.0),
        1e-9,
        "gain at DC",
    );
}

#[test]
fn a_centre_control_input_of_one_octave_puts_the_pivot_at_twice_the_centre() {
    assert_near(
        gain_at(
            tilt::<f64>(ChannelMap::MONO, 12.0).0,
            SHAPE,
            2_000.0,
            &[(0, Source::Constant(1.0))],
        ),
        1.0,
        1e-6,
        "gain at 2 kHz",
    );
}
