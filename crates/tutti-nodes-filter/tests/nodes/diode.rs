//! The diode ladder: its gain at DC and at the cutoff from the analog diode ladder
//! `1 / (8 (1 + s)^4 - 8 (1 + s)^2 + 1 + k)`.
//!
//! At `s = j` (the cutoff, which the prewarped bilinear map keeps) `(1 + j)^2 = 2j` and
//! `(1 + j)^4 = -4`, so the denominator is `(k - 31) - 16 j`; at DC it is `1 + k`. `k = 17
//! resonance`.

use crate::common::{
    Checks, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest_after,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::rendered_every_block;
use tutti_nodes_filter::{AnalogControls, DiodeLadder, DiodeSaturation};
use tutti_units::{Drive, Hz, Resonance};

const SHAPE: Shape = Shape::new(1, 3);

const SATURATIONS: [DiodeSaturation; 2] = [DiodeSaturation::Linear, DiodeSaturation::Tanh];

fn diode<F: Float>(
    map: ChannelMap,
    saturation: DiodeSaturation,
    cutoff: f64,
    resonance: f64,
) -> (DiodeLadder<F>, AnalogControls) {
    DiodeLadder::new(
        map,
        saturation,
        Hz::new(cutoff),
        Resonance::new(resonance).unwrap(),
        Drive::UNITY,
    )
}

fn linear_diode_ladder(resonance: f64) -> DiodeLadder<f64> {
    diode(
        ChannelMap::MONO,
        DiodeSaturation::Linear,
        1_000.0,
        resonance,
    )
    .0
}

fn moving<F: Float>(map: ChannelMap, saturation: DiodeSaturation) -> Instance<F> {
    moving_every(map, saturation, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(
    map: ChannelMap,
    saturation: DiodeSaturation,
    blocks: usize,
) -> Instance<F> {
    let (node, controls) = diode::<F>(map, saturation, 1_000.0, 0.3);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        controls
            .cutoff
            .store(Hz::new(500.0 + 250.0 * (block % 7) as f64));
        controls
            .resonance
            .store(Resonance::new(0.1 + 0.1 * (block % 5) as f64).unwrap());
    })
}

#[test]
fn the_ports_are_the_signal_then_the_cutoff_resonance_and_drive_inputs() {
    let (mut node, _) = diode::<f32>(ChannelMap::STEREO, DiodeSaturation::Tanh, 1_000.0, 0.5);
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
fn every_saturation_passes_the_checks_at_both_widths_mono_and_stereo() {
    for saturation in SATURATIONS {
        every_check_at_both_widths(
            SHAPE,
            Checks::ALL,
            |map| moving::<f32>(map, saturation),
            |map| moving::<f64>(map, saturation),
        );
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_saturation() {
    for saturation in SATURATIONS {
        // A move that shortens the tail starts the count again, so the cells move 100 blocks apart,
        // longer than the ring-out.
        idle_reports_are_honest_after(
            || moving_every::<f32>(ChannelMap::STEREO, saturation, 100),
            SHAPE,
            64,
            200,
        );
    }
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place_for_every_saturation() {
    for saturation in SATURATIONS {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, saturation),
            || moving::<f64>(ChannelMap::STEREO, saturation),
            SHAPE,
            1e-5,
        );
    }
}

#[test]
fn the_gain_at_dc_is_one_over_one_plus_k() {
    for resonance in [0.0, 0.05, 0.2] {
        assert_near(
            at_rest(linear_diode_ladder(resonance), SHAPE),
            1.0 / (1.0 + 17.0 * resonance),
            1e-9,
            &format!("DC gain at resonance {resonance}"),
        );
    }
}

#[test]
fn the_gain_at_the_cutoff_is_one_over_the_modulus_of_k_minus_31_minus_16_j() {
    for resonance in [0.0, 0.5] {
        let k = 17.0 * resonance;
        assert_near(
            gain_at(linear_diode_ladder(resonance), SHAPE, 1_000.0, &[]),
            1.0 / (k - 31.0).hypot(16.0),
            1e-7,
            &format!("gain at the cutoff at resonance {resonance}"),
        );
    }
}

#[test]
fn a_cutoff_control_input_of_one_octave_puts_the_gain_at_twice_the_cutoff() {
    assert_near(
        gain_at(
            linear_diode_ladder(0.0),
            SHAPE,
            2_000.0,
            &[(0, Source::Constant(1.0))],
        ),
        1.0 / 1217.0_f64.sqrt(),
        1e-7,
        "gain at 2 kHz",
    );
}

#[test]
fn a_resonance_control_input_adds_to_the_resonance() {
    let k: f64 = 17.0 * 0.5;
    assert_near(
        gain_at(
            linear_diode_ladder(0.0),
            SHAPE,
            1_000.0,
            &[(1, Source::Constant(0.5))],
        ),
        1.0 / (k - 31.0).hypot(16.0),
        1e-7,
        "gain at the cutoff",
    );
}

#[test]
fn a_cutoff_below_the_lowest_reads_as_the_lowest() {
    let (node, _) = diode::<f64>(ChannelMap::MONO, DiodeSaturation::Linear, 1.0, 0.0);
    assert_near(
        gain_at(node, SHAPE, 20.0, &[]),
        1.0 / 1217.0_f64.sqrt(),
        1e-7,
        "gain at the lowest cutoff",
    );
}

#[test]
fn a_saturating_diode_ladder_is_skipped_once_a_loud_burst_has_rung_to_exact_zero() {
    // With its saturators the dsp states no tail, so the node goes idle only when every state is
    // exactly 0. The linear ladder of the same controls is 120 dB down after about 114 blocks of
    // 64; exact zero in f32 is some way past that, and well inside 1000 blocks.
    use tutti_graph_contract::InputBlock;
    let make = || {
        let (node, controls) = diode::<f32>(ChannelMap::MONO, DiodeSaturation::Tanh, 1_000.0, 0.9);
        controls.drive.store(Drive::new(8.0));
        Instance::new(node)
    };
    let mut steps = vec![InputBlock::new(64, Source::Noise(4.0), Source::Silence); 8];
    steps.extend(vec![
        InputBlock::new(64, Source::Silence, Source::Silence);
        2_000
    ]);
    let rendered = render_honouring_idle(make(), SHAPE, RenderConfig::default(), &steps);
    let called = steps.len() - 8 - rendered.skipped;
    assert!(
        (114..=1_000).contains(&called),
        "{called} silent blocks before the node was skipped"
    );
    // It stays awake while it rings and nothing is cut: every sample a node called all along
    // writes in a block that this one is skipped in is exactly 0.
    let full = rendered_every_block(make(), SHAPE, RenderConfig::default(), &steps);
    assert!(full[8 + called..].iter().flatten().all(|&y| y == 0.0));
}
