//! The level at each frame, worked out by hand from the stage times.

use super::support::{
    ATTACK, DECAY, DELAY, HOLD, RELEASE, SHAPE, SUSTAIN, assert_stretch, blocks, envelope, frames,
    gate, level, levels, note,
};
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_modulation::EnvelopeCurve;
use tutti_units::Db;

#[test]
fn the_ports_are_the_gate_the_trigger_the_six_stage_inputs_then_the_output() {
    let (mut node, _) = envelope::<f32>(1, 1, 1.0, 1);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(
        declaration.audio_inputs().len(),
        SHAPE.signals + SHAPE.controls
    );
    assert_eq!(declaration.audio_outputs().len(), 1);
}

#[test]
fn a_rising_gate_starts_the_attack_on_its_own_frame() {
    for at in [0, 17, 63, 64] {
        let (node, _) = envelope::<f64>(48, 0, 1.0, 48);
        let out = levels(Instance::new(node), &blocks(256, Source::Step(at)));
        let at = at as usize;
        assert!(out[..at].iter().all(|&y| y == 0.0), "sound before the gate");
        assert_stretch(&out, at, 49, "the attack", |i| i / 48.0);
        assert_stretch(&out, at + 48, 100, "the sustain", |_| 1.0);
    }
}

#[test]
fn delay_hold_decay_sustain_and_release_take_their_frames() {
    // 40 frames of delay, 48 of attack, 32 of hold, and a decay of 96 frames for the whole scale,
    // so 48 to reach a sustain of a half.
    let (node, controls) = envelope::<f64>(48, 96, 0.5, 96);
    controls.delay.store(frames(40));
    controls.hold.store(frames(32));
    // The gate falls at frame 301, between two points of the control grid.
    let out = levels(Instance::new(node), &note(301, 100));
    assert!(out[..40].iter().all(|&y| y == 0.0), "the delay");
    assert_stretch(&out, 40, 48, "the attack", |i| i / 48.0);
    assert_stretch(&out, 88, 32, "the hold", |_| 1.0);
    assert_stretch(&out, 120, 48, "the decay", |i| 1.0 - i / 96.0);
    assert_stretch(&out, 168, 133, "the sustain", |_| 0.5);
    assert_stretch(&out, 301, 48, "the release", |i| 0.5 - i / 96.0);
    assert_stretch(&out, 349, 52, "after the release", |_| 0.0);
}

#[test]
fn a_decibel_release_falls_its_depth_over_its_time() {
    let (node, _) = envelope::<f64>(0, 0, 0.5, 96);
    let node = node.with_release_curve(EnvelopeCurve::db_linear(Db::new(60.0)).unwrap());
    let out = levels(Instance::new(node), &note(64, 64));
    assert_stretch(&out, 64, 64, "the release", |i| {
        0.5 * 10f64.powf(-60.0 * i / (20.0 * 96.0))
    });
}

#[test]
fn a_rising_trigger_under_a_high_gate_attacks_from_the_level() {
    let (node, _) = envelope::<f64>(48, 48, 0.5, 48);
    let step = |n| gate(n, Source::Constant(1.0)).with_signal(1, Source::Impulse(200));
    let out = levels(Instance::new(node), &[step(64); 5]);
    assert_stretch(&out, 72, 128, "the sustain before", |_| 0.5);
    assert_stretch(&out, 200, 24, "the attack again", |i| 0.5 + i / 48.0);
}

#[test]
fn each_stage_input_adds_to_its_cell() {
    let one_ms = Source::Constant(0.001);
    let driven = |control: usize, offset: Source| {
        let (node, _) = envelope::<f64>(48, 48, 0.5, 48);
        let step = |g| gate(64, g).with_control(control, offset);
        let mut script = vec![step(Source::Constant(1.0)); 6];
        script.extend(vec![step(Source::Silence); 4]);
        levels(Instance::new(node), &script)
    };
    // 1 ms is 48 frames.
    let out = driven(DELAY, one_ms);
    assert_stretch(&out, 48, 48, "the attack after a delay", |i| i / 48.0);
    let out = driven(ATTACK, one_ms);
    assert_stretch(&out, 0, 96, "a longer attack", |i| i / 96.0);
    let out = driven(HOLD, one_ms);
    assert_stretch(&out, 48, 48, "a hold", |_| 1.0);
    assert_stretch(&out, 96, 24, "the decay after it", |i| 1.0 - i / 48.0);
    let out = driven(DECAY, one_ms);
    assert_stretch(&out, 48, 48, "a longer decay", |i| 1.0 - i / 96.0);
    let out = driven(SUSTAIN, Source::Constant(0.25));
    assert_stretch(&out, 72, 200, "a higher sustain", |_| 0.75);
    let out = driven(RELEASE, one_ms);
    assert_stretch(&out, 384, 48, "a longer release", |i| 0.5 - i / 96.0);
}

#[test]
fn a_sustain_written_between_grid_points_glides_from_the_next_one() {
    let (node, controls) = envelope::<f64>(0, 0, 0.5, 48);
    let instance =
        Instance::new(node).with_tweak_at(100, move || controls.sustain.store(level(0.8)));
    let out = levels(instance, &blocks(448, Source::Constant(1.0)));
    assert_stretch(&out, 0, 112, "before the grid point", |_| 0.5);
    // The dsp moves a sustain to a new level in 5 ms, 240 frames.
    assert_stretch(&out, 112, 240, "the glide", |i| 0.5 + 0.3 * i / 240.0);
    assert_stretch(&out, 352, 90, "arrived", |_| 0.8);
}

#[test]
fn a_gate_that_is_not_a_number_keeps_the_state_of_the_frame_before() {
    let (node, _) = envelope::<f64>(48, 0, 1.0, 48);
    let script: Vec<InputBlock> = [1.0, f64::NAN, f64::NAN, 0.0, f64::NAN]
        .into_iter()
        .map(|g| gate(64, Source::Constant(g)))
        .collect();
    let out = levels(Instance::new(node), &script);
    assert_stretch(&out, 48, 144, "kept through the NaN", |_| 1.0);
    assert_stretch(&out, 192, 48, "the release", |i| 1.0 - i / 48.0);
    assert_stretch(&out, 240, 80, "released through the NaN", |_| 0.0);
}
