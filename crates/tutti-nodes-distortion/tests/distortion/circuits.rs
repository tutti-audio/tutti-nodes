//! The diode clipper, the tube stage and the hysteresis stage at points known from their models.

use crate::support::{Kind, amplitude, samples, samples_unwired, script};
use tutti_buffers::ChannelMap;
use tutti_dsp_nonlinear::HysteresisMaterial;
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_nodes_distortion::{
    ClipperDrive, DiodeClipper, Hysteresis, HysteresisDrive, TubeDrive, TubeStage,
};
use tutti_units::{Db, Hz, Normalized};

/// The corner a clipper of `cutoff` and `drive` is built at, as an f64 mono instance.
fn clipper(cutoff: f64, drive: f64) -> Instance<f64> {
    let (node, controls) = DiodeClipper::<f64>::new(ChannelMap::MONO, None);
    controls.cutoff.store(Hz::new(cutoff));
    controls
        .drive
        .store(ClipperDrive::new(Db::new(drive)).unwrap());
    Instance::new(node)
}

fn tube_stage(drive: f64) -> Instance<f64> {
    let (node, controls) = TubeStage::<f64>::new(ChannelMap::MONO, None);
    controls
        .drive
        .store(TubeDrive::new(Db::new(drive)).unwrap());
    Instance::new(node)
}

fn hysteresis(saturation: f64, drive: f64) -> Instance<f64> {
    let material = HysteresisMaterial {
        saturation: Normalized::new(saturation).unwrap(),
        ..HysteresisMaterial::default()
    };
    let (node, controls) = Hysteresis::<f64>::new(ChannelMap::MONO, material, None);
    controls
        .drive
        .store(HysteresisDrive::new(Db::new(drive)).unwrap());
    Instance::new(node)
}

#[test]
fn a_clipper_under_the_knee_is_a_one_pole_low_pass_at_its_cutoff() {
    // At -60 dB a unit of signal is 1 mV, far under the diodes' knee, so the circuit is the
    // resistor and the capacitor with the diodes' conductance beta = 2.448e-4 of the resistor's
    // in parallel: a low-pass of corner (1 + beta) f_c and gain 1 / (1 + beta) at DC, so at f_c the
    // gain is 1 / ((1 + beta) sqrt(1 + 1 / (1 + beta)^2)) = 0.707020.
    let out = samples_unwired(
        clipper(1_000.0, -60.0),
        Kind::Clipper,
        &script(48, 480, Source::Sine(1.0 / 48.0), Source::Silence),
    );
    let gain = amplitude(&out, 1.0 / 48.0, 4_800) / 1e-3;
    assert!((gain - 0.707_020).abs() < 1e-5, "{gain}");
}

#[test]
fn a_clipper_holds_a_constant_at_the_diodes_knee() {
    // +12 dB drive on a constant 1 is 3.98 V into 2.2 kOhm and the pair: the capacitor comes to rest
    // where u + beta sinh(u) = 3.98 / (n V_T), u v / (n V_T) = 0.6033 V.
    let out = samples_unwired(
        clipper(5_000.0, 12.0),
        Kind::Clipper,
        &script(8, 480, Source::Constant(1.0), Source::Silence),
    );
    let last = *out.last().unwrap();
    assert!((last - 0.603_253).abs() < 1e-5, "{last}");
}

#[test]
fn a_clipper_is_odd_so_a_sine_gains_odd_harmonics_only() {
    let out = samples_unwired(
        clipper(5_000.0, 12.0),
        Kind::Clipper,
        &script(48, 480, Source::Sine(1.0 / 48.0), Source::Silence),
    );
    let level = |k: f64| amplitude(&out, k / 48.0, 4_800);
    assert!(
        level(1.0) > 0.4 && level(3.0) > 0.02,
        "{} {}",
        level(1.0),
        level(3.0)
    );
    assert!(level(2.0) < 1e-9 * level(1.0) && level(4.0) < 1e-9 * level(1.0));
}

#[test]
fn a_control_input_of_one_octave_doubles_the_clippers_cutoff() {
    // A cell at 500 Hz with +1 octave on its control input is the clipper at 1 kHz: the corner gain
    // at 1 kHz is 0.707020 either way.
    let (node, controls) = DiodeClipper::<f64>::new(ChannelMap::MONO, None);
    controls.cutoff.store(Hz::new(500.0));
    controls
        .drive
        .store(ClipperDrive::new(Db::new(-60.0)).unwrap());
    let steps = [InputBlock::new(480, Source::Sine(1.0 / 48.0), Source::Silence)
        .with_control(0, Source::Constant(1.0))
        .with_control(1, Source::Silence); 48];
    let out = samples(Instance::new(node), Kind::Clipper, &steps);
    let gain = amplitude(&out, 1.0 / 48.0, 4_800) / 1e-3;
    assert!((gain - 0.707_020).abs() < 1e-5, "{gain}");
}

#[test]
fn a_tube_stage_has_gain_one_for_a_small_signal_at_0_db() {
    // At -60 dB a unit of signal is 1 mV on the grid, a small signal: the output is the input times
    // the drive, which is 1e-3 of a unit.
    let out = samples_unwired(
        tube_stage(-60.0),
        Kind::Tube,
        &script(48, 480, Source::Sine(1.0 / 48.0), Source::Silence),
    );
    let gain = amplitude(&out, 1.0 / 48.0, 4_800) / 1e-3;
    assert!((gain - 1.0).abs() < 5e-3, "{gain}");
}

#[test]
fn a_tube_stage_gains_even_harmonics_and_the_coupling_capacitor_removes_the_offset() {
    let out = samples_unwired(
        tube_stage(6.0),
        Kind::Tube,
        &script(100, 480, Source::Sine(1.0 / 48.0), Source::Silence),
    );
    let level = |k: f64| amplitude(&out, k / 48.0, 4_800);
    let mean = out[out.len() - 4_800..].iter().sum::<f64>() / 4_800.0;
    // The stage is not odd: the second harmonic is 13% of the fundamental at +6 dB.
    assert!(level(2.0) > 0.1 * level(1.0));
    assert!(mean.abs() < 1e-6 * level(1.0), "{mean}");
}

#[test]
fn a_tube_stage_at_rest_outputs_exactly_zero_in_both_floats() {
    for drive in [-30.0, 6.0, 30.0] {
        let silence = script(4, 64, Source::Silence, Source::Silence);
        let out = samples_unwired(tube_stage(drive), Kind::Tube, &silence);
        assert!(out.iter().all(|&y| y.to_bits() == 0), "{drive} dB: {out:?}");
        let (node, controls) = TubeStage::<f32>::new(ChannelMap::MONO, None);
        controls
            .drive
            .store(TubeDrive::new(Db::new(drive)).unwrap());
        let out =
            tutti_nodes_contract::played_unwired(Instance::new(node), Kind::Tube.shape(), &silence);
        assert!(
            out.iter().all(|&y| y.to_bits() == 0),
            "{drive} dB, f32: {out:?}"
        );
    }
}

#[test]
fn the_tube_stage_answers_an_impulse_at_the_declared_latency() {
    // The first frame that leaves the rest level by a microvolt is the impulse's own: no delay.
    let (node, _) = TubeStage::<f64>::new(ChannelMap::MONO, None);
    let steps = script(2, 64, Source::Impulse(37), Source::Silence);
    let out = samples(Instance::new(node), Kind::Tube, &steps);
    let first = out.iter().position(|y| y.abs() > 1e-6).unwrap();
    assert_eq!(first, 37);
}

#[test]
fn a_loop_of_hysteresis_leaves_the_magnetization_at_zero_field_on_either_side() {
    // A sine of 32 frames a cycle: at the zero crossings the field is 0 and the magnetization is
    // the remanence of the loop, of the sign of the way the field came from.
    let out = samples_unwired(
        hysteresis(0.2, 12.0),
        Kind::Hysteresis,
        &script(16, 64, Source::Sine(1.0 / 32.0), Source::Silence),
    );
    let sample = |n: usize| out[n];
    for cycle in 8..12 {
        let falling = sample(32 * cycle + 16);
        let rising = sample(32 * cycle + 32);
        assert!(falling > 0.01 && rising < -0.01, "{falling} {rising}");
    }
}

#[test]
fn a_material_that_is_all_reversible_has_no_loop() {
    // A saturation of 1 is a memoryless saturating curve: the field is 0 twice a cycle and so is
    // the magnetization.
    let out = samples_unwired(
        hysteresis(1.0, 12.0),
        Kind::Hysteresis,
        &script(16, 64, Source::Sine(1.0 / 32.0), Source::Silence),
    );
    for cycle in 8..12 {
        assert!(out[32 * cycle + 16].abs() < 1e-9 && out[32 * cycle + 32].abs() < 1e-9);
    }
}

#[test]
fn a_hysteresis_stage_is_odd_in_its_steady_state() {
    // Half a cycle later the field is the negative, and so is the magnetization.
    let out = samples_unwired(
        hysteresis(0.2, 12.0),
        Kind::Hysteresis,
        &script(16, 64, Source::Sine(1.0 / 32.0), Source::Silence),
    );
    for n in 640..704 {
        assert!(
            (out[n + 16] + out[n]).abs() < 1e-6,
            "{n}: {} {}",
            out[n],
            out[n + 16]
        );
    }
}

#[test]
fn a_control_input_adds_decibels_to_the_clippers_drive() {
    // A cell at 0 dB with +12 dB on its drive input is the +12 dB of the knee figure.
    let steps = [InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_control(0, Source::Silence)
        .with_control(1, Source::Constant(12.0)); 8];
    let out = samples(clipper(5_000.0, 0.0), Kind::Clipper, &steps);
    let last = *out.last().unwrap();
    assert!((last - 0.603_253).abs() < 1e-5, "{last}");
}

#[test]
fn a_control_input_adds_decibels_to_the_tube_stages_drive() {
    // A cell at 0 dB with -60 dB on the input is the small-signal stage of -60 dB.
    let step = InputBlock::new(480, Source::Sine(1.0 / 48.0), Source::Constant(-60.0));
    let out = samples(tube_stage(0.0), Kind::Tube, &[step; 48]);
    let gain = amplitude(&out, 1.0 / 48.0, 4_800) / 1e-3;
    assert!((gain - 1.0).abs() < 5e-3, "{gain}");
}

#[test]
fn a_control_input_adds_decibels_to_the_hysteresis_drive() {
    // With no loop (a saturation of 1) the magnetization is a function of the field alone: a cell
    // at -24 dB with +12 dB on the input gives what a cell at -12 dB gives, from the second grid
    // step on, when the drive has arrived.
    let steps = |control| [InputBlock::new(480, Source::Sine(1.0 / 32.0), control); 4];
    let moved = samples(
        hysteresis(1.0, -24.0),
        Kind::Hysteresis,
        &steps(Source::Constant(12.0)),
    );
    let set = samples(
        hysteresis(1.0, -12.0),
        Kind::Hysteresis,
        &steps(Source::Silence),
    );
    for n in 64..moved.len() {
        assert!(
            (moved[n] - set[n]).abs() < 1e-9,
            "{n}: {} {}",
            moved[n],
            set[n]
        );
    }
}
