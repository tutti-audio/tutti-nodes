//! The envelope follower: its time constants, the loudest channel, its tail and the checks every
//! node passes.

use std::f64::consts::E;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_contract::{
    Gap, InputBlock, Instance, LatencyBy, Shape, Source, change_while_skipped_is_heard,
    f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_knob, sound_between_silences, writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{assert_near, assert_same_after, played, script};
use tutti_nodes_modulation::{EnvelopeFollower, EnvelopeFollowerControls};
use tutti_units::{SampleRate, Samples, Seconds};

/// The signal and the attack and release control inputs.
const SHAPE: Shape = Shape::new(1, 2);

/// 10 ms at 48 kHz is a time constant of 480 frames.
const TIME: f64 = 0.01;

fn follower<F: Float>(
    map: ChannelMap,
    attack: f64,
    release: f64,
) -> (EnvelopeFollower<F>, EnvelopeFollowerControls) {
    EnvelopeFollower::new(map, Seconds::new(attack), Seconds::new(release))
}

fn mono(attack: f64, release: f64) -> Instance<f64> {
    Instance::new(follower::<f64>(ChannelMap::MONO, attack, release).0)
}

#[test]
fn the_attack_and_release_cover_one_minus_one_over_e_in_their_time_constant() {
    // 960 frames of a constant -0.8 (a magnitude of 0.8), then silence.
    let mut steps = script(15, 64, Source::Constant(-0.8), Source::Silence);
    steps.extend(script(15, 64, Source::Silence, Source::Silence));
    let out = played(mono(TIME, TIME), SHAPE, &steps);
    assert_near(out[479], 0.8 * (1.0 - 1.0 / E), 1e-9, "the attack");
    let top = 0.8 * (1.0 - (-2.0f64).exp());
    assert_near(out[959], top, 1e-9, "two constants");
    assert_near(out[959 + 480], top / E, 1e-9, "the release");
}

#[test]
fn an_attack_of_zero_reaches_the_level_in_the_first_frame() {
    let out = played(
        mono(0.0, TIME),
        SHAPE,
        &script(1, 64, Source::Constant(0.5), Source::Silence),
    );
    assert_near(out[0], 0.5, 1e-12, "frame 0");
}

#[test]
fn the_follower_reads_the_loudest_channel() {
    let out = played(
        Instance::new(follower::<f64>(ChannelMap::STEREO, 0.0, TIME).0),
        SHAPE,
        &script(
            1,
            32,
            Source::Levels([0.25, -0.75, 0.0, 0.0]),
            Source::Silence,
        ),
    );
    assert_eq!(out.len(), 32);
    assert_near(out[31], 0.75, 1e-12, "the loudest");
}

#[test]
fn each_control_input_adds_seconds_to_its_time() {
    let steps = |attack_input: f64, release_input: f64| {
        let step = |signal| {
            InputBlock::new(64, signal, Source::Silence)
                .with_control(0, Source::Constant(attack_input))
                .with_control(1, Source::Constant(release_input))
        };
        let mut steps = vec![step(Source::Constant(0.8)); 15];
        steps.extend(vec![step(Source::Silence); 15]);
        steps
    };
    let by_cell = played(mono(2.0 * TIME, 3.0 * TIME), SHAPE, &steps(0.0, 0.0));
    let by_input = played(mono(TIME, TIME), SHAPE, &steps(TIME, 2.0 * TIME));
    assert_same_after(&by_input, &by_cell, 0, 1e-12, "offsets");
}

#[test]
fn a_time_written_between_grid_points_is_taken_at_the_next_one() {
    // An instant attack; the release goes from a long time to 0 at frame 40, inside 32..48, over a
    // signal that falls silent at frame 32: the level leaves the slow fall at frame 48.
    let (node, controls) = follower::<f64>(ChannelMap::MONO, 0.0, 10.0);
    let instance =
        Instance::new(node).with_tweak_at(40, move || controls.release.store(Seconds::new(0.0)));
    let steps = [
        InputBlock::new(32, Source::Constant(1.0), Source::Silence),
        InputBlock::new(64, Source::Silence, Source::Silence),
    ];
    let out = played(instance, SHAPE, &steps);
    assert!(out[47] > 0.99, "before the grid point {}", out[47]);
    assert_near(out[48], 0.0, 1e-12, "from it");
}

#[test]
fn the_follower_reports_after_the_release_reaches_the_floor() {
    // 480 frames of release: ln(1e6) * 480 = 6631.4 frames to -120 dB, 6632 rounded up, and one
    // more: 104 silent blocks of 64 frames are called and the rest are skipped.
    let mut steps = script(2, 64, Source::Constant(0.5), Source::Silence);
    steps.extend(script(300, 64, Source::Silence, Source::Silence));
    let rendered = render_honouring_idle(mono(TIME, TIME), SHAPE, RenderConfig::default(), &steps);
    assert_eq!(rendered.skipped, 300 - 6633usize.div_ceil(64));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits() {
    let summary = idle_is_honest(
        || {
            let (node, controls) = follower::<f32>(ChannelMap::STEREO, 0.001, 0.005);
            Instance::new(node).with_tweak_at(64 * 100, move || {
                controls.release.store(Seconds::new(0.002));
            })
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 400),
    )
    .unwrap();
    assert!(summary.skipped > 600, "skipped {}", summary.skipped);
}

/// A release so long that its step is 0 in `f32`: the level stays where the sound left it, and the
/// node is skipped with its output there.
#[test]
fn a_follower_that_a_step_no_longer_moves_is_skipped_at_its_level() {
    let make = || Instance::new(follower::<f32>(ChannelMap::MONO, 0.0, 1.0e300).0);
    let mut steps = script(2, 64, Source::Constant(0.5), Source::Silence);
    steps.extend(script(20, 64, Source::Silence, Source::Silence));
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &steps).unwrap();
    assert!(summary.skipped >= 18, "{summary:?}");
    let out = played(make(), SHAPE, &steps);
    assert!(out[out.len() - 1] > 0.4, "{}", out[out.len() - 1]);
}

#[test]
fn a_release_written_while_the_follower_rests_at_a_level_wakes_it() {
    change_while_skipped_is_heard(
        || {
            let (node, controls) = follower::<f32>(ChannelMap::MONO, 0.0, 1.0e300);
            let release = controls.release;
            (Instance::new(node), move || {
                release.store(Seconds::new(0.001));
            })
        },
        SHAPE,
        RenderConfig::default(),
        Gap::new(400),
        1e-6,
    )
    .unwrap();
}

/// A follower whose times move before every block.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = follower::<F>(map, 0.001, 0.01);
    Instance::new(node).with_tweak(move |block| {
        controls
            .attack
            .store(Seconds::new(0.0005 * (block % 5) as f64));
        controls
            .release
            .store(Seconds::new(0.001 * (1 + block % 7) as f64));
    })
}

fn every_check<F: Float>(map: ChannelMap, config: RenderConfig) {
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    latency_is_as_declared(make, SHAPE, config, LatencyBy::Onset).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_follower_passes_the_checks_at_f32_and_f64_mono() {
    every_check::<f32>(ChannelMap::MONO, RenderConfig::default());
    every_check::<f64>(ChannelMap::MONO, RenderConfig::default());
}

#[test]
fn the_follower_passes_the_checks_at_f32_and_f64_stereo() {
    every_check::<f32>(ChannelMap::STEREO, RenderConfig::default());
    every_check::<f64>(ChannelMap::STEREO, RenderConfig::default());
}

#[test]
fn the_follower_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        every_check::<f32>(
            ChannelMap::MONO,
            RenderConfig::new(
                SampleRate::HZ_44100,
                MaxBlock::new(Samples::new(max)).unwrap(),
                RenderMode::Realtime,
            ),
        );
    }
}

#[test]
fn the_two_widths_play_the_same_follower_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-5,
    )
    .unwrap();
}

#[test]
fn a_follower_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || mono(0.001, 0.01),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn the_ports_are_the_signal_then_the_attack_then_the_release_then_the_envelope() {
    let (mut node, _) = follower::<f32>(ChannelMap::STEREO, TIME, TIME);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(
        maps,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::MONO]);
}

#[test]
fn a_follower_first_called_mid_stream_takes_the_cells_written_before_that_call() {
    // The cell is written after prepare and before the first call, which starts off the grid.
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || {
                let (node, controls) = follower::<f64>(ChannelMap::MONO, 0.001, 0.01);
                Instance::new(node).with_tweak_at(0, move || {
                    controls.attack.store(Seconds::new(0.02));
                })
            },
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
