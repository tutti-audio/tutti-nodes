//! The equalizer band: its gain at DC and at the frequency from the analog prototypes.
//!
//! A peak has the gain `gain` at the frequency and 1 at DC; a low shelf has `gain` at DC and half
//! its decibels at the frequency; a high shelf has 1 at DC and half the decibels at the frequency.

use crate::common::{
    Checks, RATE, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest,
};
use std::f64::consts::PI;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_filter::{BandShape, EqBand, EqControls};
use tutti_units::{Db, Hz, Q};

const SHAPE: Shape = Shape::new(1, 3);

const SHAPES: [BandShape; 3] = [BandShape::Peak, BandShape::LowShelf, BandShape::HighShelf];

fn amplitude_of(db: f64) -> f64 {
    Db::new(db).to_amplitude().get()
}

fn band<F: Float>(map: ChannelMap, shape: BandShape, q: f64, gain: f64) -> (EqBand<F>, EqControls) {
    EqBand::new(
        map,
        shape,
        Hz::new(1_000.0),
        Q::new(q).unwrap(),
        Db::new(gain),
    )
}

fn mono_eq_band(shape: BandShape, gain: f64) -> EqBand<f64> {
    band(
        ChannelMap::MONO,
        shape,
        std::f64::consts::FRAC_1_SQRT_2,
        gain,
    )
    .0
}

fn moving<F: Float>(map: ChannelMap, shape: BandShape) -> Instance<F> {
    moved_every(map, shape, 1)
}

/// [`moving`] with its cells moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, shape: BandShape, every: usize) -> Instance<F> {
    let (node, controls) = band::<F>(map, shape, 1.0, 6.0);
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
fn the_ports_are_the_signal_then_the_frequency_q_and_gain_inputs() {
    let (mut node, _) = band::<f32>(ChannelMap::STEREO, BandShape::Peak, 1.0, 6.0);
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
fn every_shape_passes_the_checks_at_both_widths_mono_and_stereo() {
    for shape in SHAPES {
        every_check_at_both_widths(
            SHAPE,
            Checks::ALL,
            |map| moving::<f32>(map, shape),
            |map| moving::<f64>(map, shape),
        );
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_shape() {
    for shape in SHAPES {
        idle_reports_are_honest(
            || moved_every::<f32>(ChannelMap::STEREO, shape, 5),
            SHAPE,
            64,
        );
    }
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place_for_every_shape() {
    for shape in SHAPES {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, shape),
            || moving::<f64>(ChannelMap::STEREO, shape),
            SHAPE,
            1e-4,
        );
    }
}

#[test]
fn a_peak_has_its_gain_at_the_frequency_and_gain_one_at_dc() {
    for gain in [-12.0, 6.0, 12.0] {
        assert_near(
            gain_at(mono_eq_band(BandShape::Peak, gain), SHAPE, 1_000.0, &[]),
            amplitude_of(gain),
            1e-6,
            &format!("gain at the frequency at {gain} dB"),
        );
        assert_near(
            at_rest(mono_eq_band(BandShape::Peak, gain), SHAPE),
            1.0,
            1e-9,
            "gain at DC",
        );
    }
}

#[test]
fn a_gain_of_zero_decibels_is_the_identity_for_every_shape() {
    for shape in SHAPES {
        assert_near(
            gain_at(mono_eq_band(shape, 0.0), SHAPE, 1_000.0, &[]),
            1.0,
            1e-9,
            &format!("{shape:?}"),
        );
    }
}

#[test]
fn a_low_shelf_has_its_gain_at_dc_and_half_the_decibels_at_the_frequency() {
    assert_near(
        at_rest(mono_eq_band(BandShape::LowShelf, 12.0), SHAPE),
        amplitude_of(12.0),
        1e-9,
        "gain at DC",
    );
    assert_near(
        gain_at(mono_eq_band(BandShape::LowShelf, 12.0), SHAPE, 1_000.0, &[]),
        amplitude_of(6.0),
        1e-6,
        "gain at the frequency",
    );
}

#[test]
fn a_high_shelf_has_gain_one_at_dc_and_half_the_decibels_at_the_frequency() {
    assert_near(
        at_rest(mono_eq_band(BandShape::HighShelf, 12.0), SHAPE),
        1.0,
        1e-9,
        "gain at DC",
    );
    assert_near(
        gain_at(
            mono_eq_band(BandShape::HighShelf, 12.0),
            SHAPE,
            1_000.0,
            &[],
        ),
        amplitude_of(6.0),
        1e-6,
        "gain at the frequency",
    );
}

#[test]
fn a_gain_control_input_adds_its_decibels_to_the_cell() {
    assert_near(
        gain_at(
            mono_eq_band(BandShape::Peak, 6.0),
            SHAPE,
            1_000.0,
            &[(2, Source::Constant(6.0))],
        ),
        amplitude_of(12.0),
        1e-6,
        "gain at the frequency",
    );
}

#[test]
fn a_frequency_control_input_of_one_octave_puts_the_peak_at_twice_the_frequency() {
    assert_near(
        gain_at(
            mono_eq_band(BandShape::Peak, 12.0),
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
fn a_q_control_input_adds_to_the_q() {
    // The analog bell `(s^2 + s A / Q + 1) / (s^2 + s / (A Q) + 1)` at the analog frequency `w`
    // the bilinear map gives 2 kHz, for a Q of 0.5 + 0.5.
    let (a, q) = (amplitude_of(6.0).sqrt(), 1.0);
    let w = (PI * 2_000.0 / RATE).tan() / (PI * 1_000.0 / RATE).tan();
    let re = 1.0 - w * w;
    let want = re.hypot(w * a / q) / re.hypot(w / (a * q));
    let (node, _) = band::<f64>(ChannelMap::MONO, BandShape::Peak, 0.5, 6.0);
    assert_near(
        gain_at(node, SHAPE, 2_000.0, &[(1, Source::Constant(0.5))]),
        want,
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_frequency_below_the_lowest_reads_as_the_lowest() {
    let (node, controls) = band::<f64>(ChannelMap::MONO, BandShape::Peak, 1.0, 12.0);
    controls.frequency.store(Hz::new(1.0));
    assert_near(
        gain_at(node, SHAPE, 20.0, &[]),
        amplitude_of(12.0),
        1e-6,
        "gain at the lowest frequency",
    );
}

#[test]
fn a_band_retuned_while_it_rings_goes_idle_after_the_ring_of_the_new_tuning() {
    use tutti_graph_contract::InputBlock;
    // A peak of 12 dB and Q 10 at 1 kHz, retuned to 40 Hz at the last loud frame. A peak of gain A
    // in amplitude squared rings with the time constant A Q / (pi f0): 2 * 10 / (pi * 40) s, 7639
    // frames, which leave 120 dB behind in ln(1e6) = 13.8 of them: 1649 blocks of 64. The figure for
    // what the states carry counts down before the node's count of silent frames can start, so
    // twice that is allowed.
    let (node, controls) = band::<f64>(ChannelMap::MONO, BandShape::Peak, 10.0, 12.0);
    let loud = 8;
    let instance = Instance::new(node).with_tweak_at((loud * 64) as u64, move || {
        controls.frequency.store(Hz::new(40.0));
    });
    let mut steps = vec![InputBlock::new(64, Source::Noise(0.5), Source::Silence); loud];
    steps.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        4_000
    ]);
    let rendered = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &steps);
    let called = steps.len() - loud - rendered.skipped;
    assert!(
        (1_649..=2 * 1_649).contains(&called),
        "{called} silent blocks before the node was skipped"
    );
}
