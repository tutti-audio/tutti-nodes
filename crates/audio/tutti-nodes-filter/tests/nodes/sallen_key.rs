//! The Sallen-Key filter: its gain at DC and at the cutoff from the analog filter
//! `{1, s, s^2} / (s^2 + (2 - k) s + 1)`, `k = 2 resonance`.
//!
//! At `s = j` (the cutoff, which the prewarped bilinear map keeps) the denominator is `j (2 - k)`
//! and each numerator has modulus 1, so every response has the gain `1 / (2 - k)` there.

use crate::common::{
    Checks, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Instance, Shape, Source};
use tutti_nodes_filter::{AnalogControls, SallenKey, SallenKeyMode, SallenKeySaturation};
use tutti_units::{Drive, Hz, Normalized, Resonance};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 3,
};

const MODES: [SallenKeyMode; 3] = [
    SallenKeyMode::LowPass,
    SallenKeyMode::BandPass,
    SallenKeyMode::HighPass,
];

fn saturations() -> [SallenKeySaturation; 2] {
    [
        SallenKeySaturation::Linear,
        SallenKeySaturation::Asinh {
            linear_part: Normalized::new(0.5).unwrap(),
        },
    ]
}

fn sallen_key<F: Float>(
    map: ChannelMap,
    mode: SallenKeyMode,
    saturation: SallenKeySaturation,
    cutoff: f64,
    resonance: f64,
) -> (SallenKey<F>, AnalogControls) {
    SallenKey::new(
        map,
        mode,
        saturation,
        Hz::new(cutoff),
        Resonance::new(resonance).unwrap(),
        Drive::UNITY,
    )
}

fn linear_sallen_key(mode: SallenKeyMode, resonance: f64) -> SallenKey<f64> {
    sallen_key(
        ChannelMap::MONO,
        mode,
        SallenKeySaturation::Linear,
        1_000.0,
        resonance,
    )
    .0
}

fn moving<F: Float>(
    map: ChannelMap,
    mode: SallenKeyMode,
    saturation: SallenKeySaturation,
) -> Instance<F> {
    moved_every(map, mode, saturation, 1)
}

/// [`moving`] with its cells moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(
    map: ChannelMap,
    mode: SallenKeyMode,
    saturation: SallenKeySaturation,
    every: usize,
) -> Instance<F> {
    let (node, controls) = sallen_key::<F>(map, mode, saturation, 1_000.0, 0.4);
    Instance::new(node).with_tweak(move |block| {
        let block = block / every;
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
    let (mut node, _) = sallen_key::<f32>(
        ChannelMap::STEREO,
        SallenKeyMode::LowPass,
        SallenKeySaturation::Linear,
        1_000.0,
        0.5,
    );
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
fn every_mode_and_saturation_passes_the_checks_at_both_widths_mono_and_stereo() {
    for mode in MODES {
        for saturation in saturations() {
            every_check_at_both_widths(
                SHAPE,
                Checks::ALL,
                |map| moving::<f32>(map, mode, saturation),
                |map| moving::<f64>(map, mode, saturation),
            );
        }
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_mode() {
    for mode in MODES {
        for saturation in saturations() {
            idle_reports_are_honest(
                || moved_every::<f32>(ChannelMap::STEREO, mode, saturation, 5),
                SHAPE,
                64,
            );
        }
    }
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place_for_every_mode() {
    for mode in MODES {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, mode, SallenKeySaturation::Linear),
            || moving::<f64>(ChannelMap::STEREO, mode, SallenKeySaturation::Linear),
            SHAPE,
            1e-5,
        );
    }
}

#[test]
fn every_mode_has_the_gain_one_over_two_minus_k_at_the_cutoff() {
    for mode in MODES {
        for (resonance, want) in [(0.0, 0.5), (0.5, 1.0), (0.75, 2.0)] {
            assert_near(
                gain_at(linear_sallen_key(mode, resonance), SHAPE, 1_000.0, &[]),
                want,
                1e-6,
                &format!("{mode:?} at resonance {resonance}"),
            );
        }
    }
}

#[test]
fn the_low_pass_has_gain_one_at_dc_and_the_others_none() {
    assert_near(
        at_rest(linear_sallen_key(SallenKeyMode::LowPass, 0.5), SHAPE),
        1.0,
        1e-9,
        "low-pass at DC",
    );
    for mode in [SallenKeyMode::BandPass, SallenKeyMode::HighPass] {
        assert_near(
            at_rest(linear_sallen_key(mode, 0.5), SHAPE),
            0.0,
            1e-9,
            &format!("{mode:?} at DC"),
        );
    }
}

#[test]
fn a_cutoff_control_input_of_one_octave_puts_the_gain_at_twice_the_cutoff() {
    assert_near(
        gain_at(
            linear_sallen_key(SallenKeyMode::LowPass, 0.0),
            SHAPE,
            2_000.0,
            &[(0, Source::Constant(1.0))],
        ),
        0.5,
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_resonance_control_input_adds_to_the_resonance() {
    assert_near(
        gain_at(
            linear_sallen_key(SallenKeyMode::LowPass, 0.0),
            SHAPE,
            1_000.0,
            &[(1, Source::Constant(0.5))],
        ),
        1.0,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_cutoff_below_the_lowest_reads_as_the_lowest() {
    let (node, _) = sallen_key::<f64>(
        ChannelMap::MONO,
        SallenKeyMode::LowPass,
        SallenKeySaturation::Linear,
        1.0,
        0.0,
    );
    assert_near(
        gain_at(node, SHAPE, 20.0, &[]),
        0.5,
        1e-6,
        "gain at the lowest cutoff",
    );
}
