//! The checks every node passes, the idle report and the writes that wake a skipped envelope.

use super::support::{SHAPE, envelope, frames, level, note};
use tutti_buffers::Float;
use tutti_graph_contract::{
    Change, Gap, Instance, Source, change_while_skipped_is_heard, every_change_wakes,
    f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_modulation::{EnvelopeControls, MAX_STAGE_TIME};

/// A gate and a trigger of sines: they rise and fall many times wherever a check plays sound. No
/// frame of either is at the threshold, where the two widths round apart.
fn sounding<F: Float>() -> Instance<F> {
    let (node, _) = envelope::<F>(48, 96, 0.5, 96);
    Instance::new(node)
        .with_sound(0, Source::Sine(1.0 / 307.0))
        .with_sound(1, Source::Sine(1.0 / 113.0))
}

#[test]
fn the_envelope_passes_the_checks() {
    let config = RenderConfig::default();
    writes_every_output_sample(sounding::<f32>, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(sounding::<f32>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(sounding::<f32>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(sounding::<f64>, SHAPE, config).unwrap();
    process_does_not_allocate(sounding::<f32>, SHAPE, config).unwrap();
    first_call_equals_silence_before(
        sounding::<f64>,
        SHAPE,
        config,
        tutti_units::Frame::new(1_000),
    )
    .unwrap();
    f32_agrees_with_f64(sounding::<f32>, sounding::<f64>, SHAPE, config, None, 1e-6).unwrap();
}

#[test]
fn a_released_envelope_is_skipped_and_the_next_gate_starts_it_as_a_called_one() {
    let mut script = note(200, 640);
    script.extend(note(200, 640));
    let summary = idle_is_honest(
        || Instance::new(envelope::<f64>(48, 96, 0.5, 96).0),
        SHAPE,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    // Each silence is 10 blocks: the first has the release in it, the second is the first of zeros
    // and reports.
    assert_eq!(summary.skipped, 16);
}

/// The silent blocks of the skip-write scripts, far past the release.
const SILENT: usize = 240;

/// A gate that is high a third of each 128 frames, so every stage plays.
fn gated() -> Gap {
    Gap::new(SILENT)
        .with_signal(Source::Sine(1.0 / 256.0))
        .with_after(16)
}

#[test]
fn a_release_written_while_skipped_is_heard_from_the_first_call_after_it() {
    change_while_skipped_is_heard(
        || {
            let (node, controls) = envelope::<f64>(48, 96, 0.5, 96);
            (Instance::new(node), move || {
                controls.release.store(frames(48));
            })
        },
        SHAPE,
        RenderConfig::default(),
        gated(),
        0.0,
    )
    .unwrap();
}

#[test]
fn every_cell_of_the_envelope_wakes_it() {
    every_change_wakes(
        || {
            let (node, controls) = envelope::<f64>(48, 96, 0.5, 96);
            let EnvelopeControls {
                delay,
                attack,
                hold,
                decay,
                sustain,
                release,
            } = controls;
            let writes = vec![
                Change::new("delay", move || delay.store(frames(16))),
                Change::new("attack", move || attack.store(frames(24))),
                Change::new("hold", move || hold.store(frames(32))),
                Change::new("decay", move || decay.store(frames(48))),
                Change::new("sustain", move || sustain.store(level(0.25))),
                Change::new("release", move || release.store(frames(48))),
            ];
            (Instance::new(node), writes)
        },
        SHAPE,
        0,
        RenderConfig::default(),
        // A gate long enough to reach the sustain.
        gated().with_signal(Source::Sine(1.0 / 1_024.0)),
        0.0,
    )
    .unwrap();
}

#[test]
fn a_stage_time_past_the_longest_reads_as_the_longest() {
    let attack = |seconds| {
        let (node, controls) = envelope::<f64>(48, 0, 1.0, 48);
        controls.attack.store(seconds);
        super::support::levels(Instance::new(node), &note(128, 0))
    };
    let longest = attack(MAX_STAGE_TIME);
    assert_eq!(attack(tutti_units::Seconds::new(1e9)), longest);
    assert!(longest[127] > 0.0);
}

#[test]
fn an_envelope_first_called_late_takes_its_cells_at_once() {
    first_call_equals_silence_before(
        || {
            let (node, controls) = envelope::<f64>(48, 96, 0.5, 96);
            Instance::new(node)
                .with_sound(0, Source::Sine(1.0 / 307.0))
                .with_tweak_at(0, move || controls.attack.store(frames(160)))
        },
        SHAPE,
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}

#[test]
fn a_block_is_marked_silent_when_its_level_is_all_zeros_and_not_before() {
    // The gate and the inputs are silent through the release, which still sounds.
    let mut script = note(128, 256);
    script.iter_mut().for_each(|step| step.frames = 64);
    let out = render_honouring_idle(
        Instance::new(envelope::<f64>(48, 96, 0.5, 96).0),
        SHAPE,
        RenderConfig::default(),
        &script,
    );
    // Block 2 has the release in it; block 3 is the first of zeros, after which the node is skipped.
    assert!(out.blocks[2].iter().any(|&y| y != 0.0));
    assert!(out.blocks[3].iter().all(|&y| y == 0.0));
    assert_eq!((out.silenced, out.skipped), (1, 2));
}
