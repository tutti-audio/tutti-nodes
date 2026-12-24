//! The Moog ladder: its gain at DC and at the cutoff from the analog ladder `1 / ((1 + s)^4 + k)`.
//!
//! At `s = j` (the cutoff, which the prewarped bilinear map keeps) `(1 + j)^4 = -4`, so a 24 dB
//! low-pass has gain `1 / |4 - k|` there and a 12 dB tap `0.5 / |1 - k / 4|`; the high-pass taps
//! have the same gains at the cutoff and none at DC. `k = 4 resonance`.

use crate::common::{
    Checks, RATE, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest_after,
};
use std::f64::consts::PI;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Instance, Shape, Source};
use tutti_nodes_filter::{AnalogControls, Ladder, LadderSaturation, LadderType};
use tutti_units::{Drive, Hz, Resonance};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 3,
};

const TYPES: [LadderType; 4] = [
    LadderType::LP12,
    LadderType::LP24,
    LadderType::HP12,
    LadderType::HP24,
];

const SATURATIONS: [LadderSaturation; 3] = [
    LadderSaturation::Linear,
    LadderSaturation::Input,
    LadderSaturation::PerStage,
];

fn ladder<F: Float>(
    map: ChannelMap,
    ladder_type: LadderType,
    saturation: LadderSaturation,
    cutoff: f64,
    resonance: f64,
    drive: f64,
) -> (Ladder<F>, AnalogControls) {
    Ladder::new(
        map,
        ladder_type,
        saturation,
        Hz::new(cutoff),
        Resonance::new(resonance).unwrap(),
        Drive::new(drive),
    )
}

/// A linear mono ladder of `ladder_type` at 1 kHz, resonance `resonance`, drive 1.
fn linear_ladder(ladder_type: LadderType, resonance: f64) -> Ladder<f64> {
    ladder(
        ChannelMap::MONO,
        ladder_type,
        LadderSaturation::Linear,
        1_000.0,
        resonance,
        1.0,
    )
    .0
}

/// A ladder whose cutoff and resonance cells move before every block.
fn moving<F: Float>(
    map: ChannelMap,
    ladder_type: LadderType,
    saturation: LadderSaturation,
) -> Instance<F> {
    moving_every(map, ladder_type, saturation, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(
    map: ChannelMap,
    ladder_type: LadderType,
    saturation: LadderSaturation,
    blocks: usize,
) -> Instance<F> {
    let (node, controls) = ladder::<F>(map, ladder_type, saturation, 1_000.0, 0.5, 1.0);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        controls
            .cutoff
            .store(Hz::new(500.0 + 250.0 * (block % 7) as f64));
        controls
            .resonance
            .store(Resonance::new(0.2 + 0.1 * (block % 5) as f64).unwrap());
        controls
            .drive
            .store(Drive::new(0.5 + 0.25 * (block % 3) as f64));
    })
}

#[test]
fn the_ports_are_the_signal_then_the_cutoff_resonance_and_drive_inputs() {
    let (mut node, _) = ladder::<f32>(
        ChannelMap::STEREO,
        LadderType::LP24,
        LadderSaturation::Linear,
        1_000.0,
        0.5,
        1.0,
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
fn every_tap_and_saturation_passes_the_checks_at_both_widths_mono_and_stereo() {
    for ty in TYPES {
        for saturation in SATURATIONS {
            every_check_at_both_widths(
                SHAPE,
                Checks::ALL,
                |map| moving::<f32>(map, ty, saturation),
                |map| moving::<f64>(map, ty, saturation),
            );
        }
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_tap() {
    for ty in TYPES {
        let make = || {
            let (node, controls) = ladder::<f32>(
                ChannelMap::STEREO,
                ty,
                LadderSaturation::PerStage,
                1_000.0,
                0.5,
                1.0,
            );
            // A move that shortens the tail starts the count again, so the cells move 100 blocks apart,
            // longer than the ring-out.
            Instance::new(node).with_tweak(move |block| {
                controls
                    .cutoff
                    .store(Hz::new(500.0 + 250.0 * (block / 100 % 7) as f64));
            })
        };
        idle_reports_are_honest_after(make, SHAPE, 64, 200);
    }
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place_for_every_tap() {
    for ty in TYPES {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, ty, LadderSaturation::Linear),
            || moving::<f64>(ChannelMap::STEREO, ty, LadderSaturation::Linear),
            SHAPE,
            1e-5,
        );
    }
}

#[test]
fn a_low_pass_at_resonance_zero_has_the_gain_one_half_or_one_quarter_at_the_cutoff() {
    let gain_for = |ladder_type| gain_at(linear_ladder(ladder_type, 0.0), SHAPE, 1_000.0, &[]);
    assert_near(gain_for(LadderType::LP12), 0.5, 1e-6, "LP12 at the cutoff");
    assert_near(gain_for(LadderType::LP24), 0.25, 1e-6, "LP24 at the cutoff");
}

#[test]
fn a_high_pass_at_resonance_zero_has_the_gain_of_its_low_pass_at_the_cutoff_and_none_at_dc() {
    let gain_for = |ladder_type| gain_at(linear_ladder(ladder_type, 0.0), SHAPE, 1_000.0, &[]);
    assert_near(gain_for(LadderType::HP12), 0.5, 1e-6, "HP12 at the cutoff");
    assert_near(gain_for(LadderType::HP24), 0.25, 1e-6, "HP24 at the cutoff");
    assert_near(
        at_rest(linear_ladder(LadderType::HP12, 0.0), SHAPE),
        0.0,
        1e-9,
        "HP12 at DC",
    );
    assert_near(
        at_rest(linear_ladder(LadderType::HP24, 0.0), SHAPE),
        0.0,
        1e-9,
        "HP24 at DC",
    );
}

#[test]
fn a_low_pass_has_the_gain_one_over_one_plus_k_at_dc() {
    for resonance in [0.0, 0.25, 0.5] {
        for ty in [LadderType::LP12, LadderType::LP24] {
            assert_near(
                at_rest(linear_ladder(ty, resonance), SHAPE),
                1.0 / (1.0 + 4.0 * resonance),
                1e-9,
                &format!("{ty:?} at resonance {resonance}"),
            );
        }
    }
}

#[test]
fn the_resonance_moves_the_gain_at_the_cutoff_to_one_over_four_minus_k() {
    // k = 2 at a resonance of 0.5: a 24 dB low-pass has 1 / (4 - 2), a 12 dB one 0.5 / (1 - 0.5).
    assert_near(
        gain_at(linear_ladder(LadderType::LP24, 0.5), SHAPE, 1_000.0, &[]),
        0.5,
        1e-6,
        "LP24 at resonance 0.5",
    );
    assert_near(
        gain_at(linear_ladder(LadderType::LP12, 0.5), SHAPE, 1_000.0, &[]),
        1.0,
        1e-6,
        "LP12 at resonance 0.5",
    );
}

#[test]
fn the_drive_multiplies_the_input_of_a_linear_ladder() {
    let (node, _) = ladder::<f64>(
        ChannelMap::MONO,
        LadderType::LP24,
        LadderSaturation::Linear,
        1_000.0,
        0.0,
        2.0,
    );
    assert_near(
        gain_at(node, SHAPE, 1_000.0, &[]),
        0.5,
        1e-6,
        "gain at the cutoff at drive 2",
    );
}

#[test]
fn a_drive_above_the_highest_reads_as_the_highest() {
    // A linear 24 dB ladder at no resonance has a gain of `drive / 4` at the cutoff. The dsp's
    // highest drive is 1000, so a cell of 100 plays at 100 (a gain of 25) and one of 1e9 at 1000
    // (a gain of 250).
    for (drive, want) in [(100.0, 25.0), (1.0e9, 250.0)] {
        let (node, _) = ladder::<f64>(
            ChannelMap::MONO,
            LadderType::LP24,
            LadderSaturation::Linear,
            1_000.0,
            0.0,
            drive,
        );
        assert_near(
            gain_at(node, SHAPE, 1_000.0, &[]),
            want,
            1e-6 * want,
            &format!("gain at the cutoff at drive {drive}"),
        );
    }
}

#[test]
fn a_drive_control_input_adds_to_the_drive() {
    // A cell of 1 and an input of +1 is a drive of 2: a gain of 0.5 at the cutoff.
    assert_near(
        gain_at(
            linear_ladder(LadderType::LP24, 0.0),
            SHAPE,
            1_000.0,
            &[(2, Source::Constant(1.0))],
        ),
        0.5,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_cutoff_control_input_of_one_octave_puts_the_low_pass_gain_at_twice_the_cutoff() {
    assert_near(
        gain_at(
            linear_ladder(LadderType::LP24, 0.0),
            SHAPE,
            2_000.0,
            &[(0, Source::Constant(1.0))],
        ),
        0.25,
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_resonance_control_input_adds_to_the_resonance() {
    // A cell of 0 and an input of +0.5 is a resonance of 0.5: a gain of 0.5 at the cutoff.
    assert_near(
        gain_at(
            linear_ladder(LadderType::LP24, 0.0),
            SHAPE,
            1_000.0,
            &[(1, Source::Constant(0.5))],
        ),
        0.5,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_cutoff_below_the_lowest_reads_as_the_lowest() {
    let (node, _) = ladder::<f64>(
        ChannelMap::MONO,
        LadderType::LP24,
        LadderSaturation::Linear,
        1.0,
        0.0,
        1.0,
    );
    assert_near(
        gain_at(node, SHAPE, 20.0, &[]),
        0.25,
        1e-6,
        "gain at the lowest cutoff",
    );
}

#[test]
fn a_cutoff_above_the_highest_reads_as_the_highest_not_as_the_last_design_that_worked() {
    // The highest cutoff is 0.499 of the rate; `(1 + w^2)^-2` is the gain of `1 / (1 + s)^4` at
    // the analog frequency `w` that the bilinear map gives 10 kHz when the cutoff is the highest.
    let (node, _) = ladder::<f64>(
        ChannelMap::MONO,
        LadderType::LP24,
        LadderSaturation::Linear,
        1.0e9,
        0.0,
        1.0,
    );
    let warp = (PI * 10_000.0 / RATE).tan() / (PI * 0.499).tan();
    assert_near(
        gain_at(node, SHAPE, 10_000.0, &[]),
        (1.0 + warp * warp).powi(-2),
        1e-6,
        "gain at 10 kHz",
    );
}
