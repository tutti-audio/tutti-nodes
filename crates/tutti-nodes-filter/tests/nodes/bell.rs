//! The matched bell: its gain at the centre and at DC from the analog bell
//! `(s^2 + s A / Q + 1) / (s^2 + s / (A Q) + 1)` with `A = 10^(gain / 40)`, `A^2` at the centre
//! and 1 far from it.

use crate::common::{
    Checks, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_filter::{Bell, EqControls};
use tutti_units::{Db, Hz, Q};

const SHAPE: Shape = Shape::new(1, 3);

fn amplitude_of(db: f64) -> f64 {
    Db::new(db).to_amplitude().get()
}

fn bell<F: Float>(map: ChannelMap, centre: f64, gain: f64) -> (Bell<F>, EqControls) {
    Bell::new(
        map,
        Hz::new(centre),
        Q::new(std::f64::consts::FRAC_1_SQRT_2).unwrap(),
        Db::new(gain),
    )
}

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    moved_every(map, 1)
}

/// [`moving`] with its cells moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, every: usize) -> Instance<F> {
    let (node, controls) = bell::<F>(map, 1_000.0, 6.0);
    Instance::new(node).with_tweak(move |block| {
        let block = block / every;
        controls
            .frequency
            .store(Hz::new(500.0 + 250.0 * (block % 7) as f64));
        controls
            .q
            .store(Q::new(0.5 + 0.25 * (block % 5) as f64).unwrap());
        controls
            .gain
            .store(Db::new(-6.0 + 3.0 * (block % 5) as f64));
    })
}

#[test]
fn the_ports_are_the_signal_then_the_centre_q_and_gain_inputs() {
    let (mut node, _) = bell::<f32>(ChannelMap::STEREO, 1_000.0, 6.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(
        inputs,
        [
            ChannelMap::STEREO,
            ChannelMap::MONO,
            ChannelMap::MONO,
            ChannelMap::MONO
        ]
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
fn the_bell_passes_the_checks_at_both_widths_mono_and_stereo() {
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
fn a_bell_has_its_gain_at_the_centre_and_gain_one_at_dc() {
    for gain in [-12.0, 6.0, 12.0] {
        assert_near(
            gain_at(
                bell::<f64>(ChannelMap::MONO, 1_000.0, gain).0,
                SHAPE,
                1_000.0,
                &[],
            ),
            amplitude_of(gain),
            1e-6,
            &format!("gain at the centre at {gain} dB"),
        );
        assert_near(
            at_rest(bell::<f64>(ChannelMap::MONO, 1_000.0, gain).0, SHAPE),
            1.0,
            1e-6,
            &format!("gain at DC at {gain} dB"),
        );
    }
}

#[test]
fn a_bell_near_nyquist_keeps_its_gain_at_the_centre() {
    // 16 kHz at a rate of 48 kHz, where the cookbook bell is squeezed.
    assert_near(
        gain_at(
            bell::<f64>(ChannelMap::MONO, 16_000.0, 12.0).0,
            SHAPE,
            16_000.0,
            &[],
        ),
        amplitude_of(12.0),
        1e-6,
        "gain at 16 kHz",
    );
}

#[test]
fn a_gain_of_zero_decibels_is_the_identity() {
    assert_near(
        gain_at(
            bell::<f64>(ChannelMap::MONO, 1_000.0, 0.0).0,
            SHAPE,
            1_000.0,
            &[],
        ),
        1.0,
        1e-9,
        "gain at the centre",
    );
}

#[test]
fn a_gain_control_input_adds_its_decibels_to_the_cell() {
    assert_near(
        gain_at(
            bell::<f64>(ChannelMap::MONO, 1_000.0, 6.0).0,
            SHAPE,
            1_000.0,
            &[(2, Source::Constant(6.0))],
        ),
        amplitude_of(12.0),
        1e-6,
        "gain at the centre",
    );
}

#[test]
fn a_centre_control_input_of_one_octave_puts_the_bell_at_twice_the_centre() {
    assert_near(
        gain_at(
            bell::<f64>(ChannelMap::MONO, 1_000.0, 12.0).0,
            SHAPE,
            2_000.0,
            &[(0, Source::Constant(1.0))],
        ),
        amplitude_of(12.0),
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_gain_above_the_highest_reads_as_the_highest() {
    // The dsp bell takes 120 dB at most: a cell of 1000 dB plays as 120 dB at the centre.
    let (node, _) = bell::<f64>(ChannelMap::MONO, 4_000.0, 1_000.0);
    assert_near(
        gain_at(node, SHAPE, 4_000.0, &[]) / amplitude_of(120.0),
        1.0,
        1e-3,
        "gain at the centre over 120 dB",
    );
}

#[test]
fn a_bell_that_has_heard_only_silence_is_at_rest_and_skipped_after_one_call() {
    use tutti_graph_contract::InputBlock;
    let (node, _) = bell::<f64>(ChannelMap::MONO, 1_000.0, 6.0);
    let steps = vec![InputBlock::new(64, Source::Silence, Source::Silence); 20];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    assert_eq!((rendered.reported, rendered.skipped), (1, 19));
}
