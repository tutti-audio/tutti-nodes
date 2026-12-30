//! Each control input adds to its cell, in the units of its node.

use crate::support::{additive, driven, fed_back, fm, fof, grains, play, quiet, vosim};
use tutti_graph_contract::{Instance, Source};
use tutti_nodes_contract::assert_near;
use tutti_nodes_synthesis::Fm;
use tutti_units::{Amplitude, Cents, Hz, ModulationIndex, Normalized, Seconds};

/// Panics unless the control input `index` at `offset` over the node `base` gives what `written`,
/// whose cell is that much further, gives, and that is not what `base` gives alone.
fn assert_adds(
    controls: usize,
    index: usize,
    offset: f64,
    written: Instance<f64>,
    base: impl Fn() -> Instance<f64>,
) {
    let cell = play(written, controls, &quiet(1_024));
    let script = driven(quiet(1_024), index, Source::Constant(offset));
    let input = play(base(), controls, &script);
    let plain = play(base(), controls, &quiet(1_024));
    let moved = cell.iter().zip(&plain).any(|(a, b)| (a - b).abs() > 1e-6);
    assert!(moved, "control {index}: the write is not heard");
    for (n, (got, want)) in input.into_iter().zip(cell).enumerate() {
        assert_near(got, want, 1e-9, &format!("control {index}: frame {n}"));
    }
}

#[test]
fn each_control_input_of_an_fm_voice_adds_to_its_cell() {
    let make = |hz: f64, level: f64, index: f64, feedback: f64| {
        let (node, controls) = fm::<f64>();
        controls.frequency.store(Hz::new(hz));
        controls.level.store(Amplitude::clamped(level));
        controls.index.store(ModulationIndex::clamped(index));
        controls.feedback.store(ModulationIndex::clamped(feedback));
        Instance::new(node)
    };
    let base = || make(500.0, 1.0, 1.0, 0.25);
    assert_adds(4, 0, 1.0, make(1_000.0, 1.0, 1.0, 0.25), base);
    assert_adds(4, 1, -20.0, make(500.0, 0.1, 1.0, 0.25), base);
    assert_adds(4, 2, 0.5, make(500.0, 1.0, 1.5, 0.25), base);
    // Feedback acts on an operator routed to itself.
    let looped = |feedback: f64| {
        let (node, controls) = Fm::<f64>::new(fed_back(), Hz::new(500.0));
        controls.feedback.store(ModulationIndex::clamped(feedback));
        Instance::new(node)
    };
    assert_adds(4, 3, 0.5, looped(0.75), || looped(0.25));
}

#[test]
fn each_control_input_of_an_additive_bank_adds_to_its_cell() {
    let make = |hz: f64, level: f64| {
        let (node, controls) = additive::<f64>();
        controls.frequency.store(Hz::new(hz));
        controls.level.store(Amplitude::clamped(level));
        Instance::new(node)
    };
    let base = || make(500.0, 1.0);
    assert_adds(2, 0, 1.0, make(1_000.0, 1.0), base);
    assert_adds(2, 1, -20.0, make(500.0, 0.1), base);
}

#[test]
fn each_control_input_of_a_vosim_adds_to_its_cell() {
    let make = |fundamental: f64, formant: f64, decay: f64, amplitude: f64| {
        let (node, controls) = vosim::<f64>();
        controls.fundamental.store(Hz::new(fundamental));
        controls.formant.store(Hz::new(formant));
        controls.decay.store(Normalized::new(decay).unwrap());
        controls.amplitude.store(Amplitude::clamped(amplitude));
        Instance::new(node)
    };
    let base = || make(240.0, 2_400.0, 0.5, 1.0);
    assert_adds(4, 0, 1.0, make(480.0, 2_400.0, 0.5, 1.0), base);
    assert_adds(4, 1, 1.0, make(240.0, 4_800.0, 0.5, 1.0), base);
    assert_adds(4, 2, 0.25, make(240.0, 2_400.0, 0.75, 1.0), base);
    assert_adds(4, 3, -20.0, make(240.0, 2_400.0, 0.5, 0.1), base);
}

#[test]
fn each_control_input_of_a_fof_adds_to_its_cell() {
    // Fundamental, formant, bandwidth, rise, duration, amplitude.
    let make = |values: [f64; 6]| {
        let (node, controls) = fof::<f64>(16);
        let [fundamental, formant, bandwidth, rise, duration, amplitude] = values;
        controls.fundamental.store(Hz::new(fundamental));
        controls.formant.store(Hz::new(formant));
        controls.bandwidth.store(Hz::new(bandwidth));
        controls.rise.store(Seconds::new(rise));
        controls.duration.store(Seconds::new(duration));
        controls.amplitude.store(Amplitude::clamped(amplitude));
        Instance::new(node)
    };
    let values = [240.0, 1_500.0, 80.0, 0.001, 0.004, 1.0];
    let base = || make(values);
    for (index, offset, moved) in [
        (0, 1.0, 480.0),
        (1, 1.0, 3_000.0),
        (2, 1.0, 160.0),
        (3, 0.001, 0.002),
        (4, 0.004, 0.008),
        (5, -20.0, 0.1),
    ] {
        let mut written = values;
        written[index] = moved;
        assert_adds(6, index, offset, make(written), base);
    }
}

#[test]
fn each_control_input_of_a_granular_player_adds_to_its_cell() {
    // Density, length, position, pitch, position jitter, timing jitter.
    let make = |values: [f64; 6]| {
        let (node, controls) = grains::<f64>(50, 8);
        let [
            density,
            length,
            position,
            pitch,
            position_jitter,
            timing_jitter,
        ] = values;
        controls.density.store(Hz::new(density));
        controls.length.store(Seconds::new(length));
        controls.position.store(Normalized::new(position).unwrap());
        controls.pitch.store(Cents::new(pitch));
        controls
            .position_jitter
            .store(Normalized::new(position_jitter).unwrap());
        controls
            .timing_jitter
            .store(Normalized::new(timing_jitter).unwrap());
        Instance::new(node)
    };
    let values = [240.0, 0.001, 0.25, 0.0, 0.0, 0.0];
    let base = || make(values);
    for (index, offset, moved) in [
        (0, 1.0, 480.0),
        (1, 0.001, 0.002),
        (2, 0.25, 0.5),
        (3, 1_200.0, 1_200.0),
        (4, 0.25, 0.25),
        (5, 0.5, 0.5),
    ] {
        let mut written = values;
        written[index] = moved;
        assert_adds(6, index, offset, make(written), base);
    }
}
