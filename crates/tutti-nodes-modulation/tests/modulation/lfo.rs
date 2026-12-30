//! The LFO: its waves at stated frames, its phase, its rate and the checks every node passes.

use arc_lend::Publisher;
use std::f64::consts::TAU;
use tutti_buffers::{Float, MaxBlock};
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Shape, Source, change_while_skipped_is_heard, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::song::stopped_on;
use tutti_nodes_contract::{assert_near, assert_same_after, assert_same_bits, played, script};
use tutti_nodes_modulation::{Lfo, LfoControls, LfoWave};
use tutti_units::{BeatDuration, Hz, SampleRate, Samples};

/// The rate control input and no signal.
const SHAPE: Shape = Shape::new(0, 1);

/// 100 Hz at 48 kHz is a period of 480 frames.
const RATE_HZ: f64 = 100.0;

fn lfo<F: Float>(wave: LfoWave, rate: f64) -> (Lfo<F>, LfoControls) {
    Lfo::new(wave, Hz::new(rate))
}

/// The first `frames` frames of an LFO with its input unwired.
fn wave_of(wave: LfoWave, rate: f64, frames: usize) -> Vec<f64> {
    played(
        Instance::new(lfo::<f64>(wave, rate).0),
        SHAPE,
        &script(frames / 480, 480, Source::Silence, Source::Silence),
    )
}

#[test]
fn a_sine_lfo_follows_sin_two_pi_f_n_over_the_rate() {
    for (n, y) in wave_of(LfoWave::Sine, RATE_HZ, 960).iter().enumerate() {
        let want = (TAU * RATE_HZ * n as f64 / 48_000.0).sin();
        assert_near(*y, want, 1e-9, &format!("frame {n}"));
    }
}

#[test]
fn a_triangle_and_a_square_have_their_values_at_the_quarters_of_the_period() {
    let triangle = wave_of(LfoWave::Triangle, RATE_HZ, 480);
    for (frame, want) in [(0, 0.0), (60, 0.5), (120, 1.0), (240, 0.0), (360, -1.0)] {
        assert_near(triangle[frame], want, 1e-9, &format!("triangle {frame}"));
    }
    let square = wave_of(LfoWave::Square, RATE_HZ, 480);
    assert_near(square[120], 1.0, 1e-12, "square high");
    assert_near(square[360], -1.0, 1e-12, "square low");
}

#[test]
fn a_negative_rate_runs_the_wave_backwards() {
    let out = wave_of(LfoWave::Sine, -RATE_HZ, 480);
    assert_near(out[120], -1.0, 1e-9, "frame 120");
    assert_near(out[360], 1.0, 1e-9, "frame 360");
}

#[test]
fn an_octave_on_the_rate_input_gives_the_output_of_twice_the_rate() {
    let over = |rate: f64, input: Source| {
        played(
            Instance::new(lfo::<f64>(LfoWave::Sine, rate).0),
            SHAPE,
            &script(4, 256, Source::Silence, input),
        )
    };
    assert_same_after(
        &over(RATE_HZ, Source::Constant(1.0)),
        &over(2.0 * RATE_HZ, Source::Silence),
        0,
        1e-9,
        "+1 octave",
    );
}

#[test]
fn a_rate_written_between_grid_points_is_taken_at_the_next_and_keeps_the_phase() {
    // A sine at 100 Hz; the rate goes to 0 at frame 40, inside the stretch 32..48, so the wave stops
    // at frame 48, where it holds `sin(2 pi 100 48 / 48000)`.
    let (node, controls) = lfo::<f64>(LfoWave::Sine, RATE_HZ);
    let instance = Instance::new(node).with_tweak_at(40, move || controls.rate.store(Hz::new(0.0)));
    let out = played(
        instance,
        SHAPE,
        &script(1, 128, Source::Silence, Source::Silence),
    );
    let phase_at = |n: f64| (TAU * RATE_HZ * n / 48_000.0).sin();
    assert_near(out[47], phase_at(47.0), 1e-9, "before the grid point");
    for y in &out[48..] {
        assert_near(*y, phase_at(48.0), 1e-9, "held at the phase of frame 48");
    }
}

#[test]
fn an_lfo_first_called_mid_stream_plays_its_wave_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(lfo::<f64>(LfoWave::Sine, RATE_HZ).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn an_lfo_that_moves_never_reports_idle() {
    let rendered = render_honouring_idle(
        Instance::new(lfo::<f32>(LfoWave::Sine, RATE_HZ).0),
        SHAPE,
        RenderConfig::default(),
        &script(20, 64, Source::Silence, Source::Silence),
    );
    assert_eq!((rendered.reported, rendered.skipped), (0, 0));
}

/// A rate written to 0 leaves the wave where it is, here a quarter cycle in: the node is skipped
/// with its output there, the bits a call would give.
#[test]
fn an_lfo_at_a_rate_of_zero_is_skipped_where_its_wave_stands() {
    let make = || {
        let (node, controls) = lfo::<f64>(LfoWave::Sine, RATE_HZ);
        // 120 frames at 100 Hz are a quarter cycle.
        Instance::new(node).with_tweak_at(120, move || controls.rate.store(Hz::ZERO))
    };
    let steps = script(20, 120, Source::Silence, Source::Silence);
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &steps).unwrap();
    assert_eq!(summary.skipped, 18, "{summary:?}");
    let out = played(make(), SHAPE, &steps);
    // The rate is read at frame 128, the first point of the grid past the write.
    assert!(out[128..].iter().all(|&y| y == out[128] && y > 0.99));
}

#[test]
fn a_rate_written_while_an_lfo_is_skipped_moves_it_on_from_where_it_stood() {
    change_while_skipped_is_heard(
        || {
            let (node, controls) = lfo::<f64>(LfoWave::Sine, 0.0);
            let rate = controls.rate;
            (Instance::new(node), move || rate.store(Hz::new(RATE_HZ)))
        },
        SHAPE,
        RenderConfig::default(),
        Gap::new(400),
        1e-12,
    )
    .unwrap();
}

/// A stopped transport's place stands: a synced LFO is skipped with its output there until the
/// transport or its length is written.
#[test]
fn a_synced_lfo_under_a_stopped_transport_is_skipped_at_its_place() {
    let make = || {
        let session = Publisher::new(stopped_on(2.25));
        Instance::new(Lfo::<f64>::synced(LfoWave::Sine, &session, BeatDuration::new(1.0)).0)
    };
    let steps = script(20, 64, Source::Silence, Source::Silence);
    let shape = Shape::new(0, 0);
    let summary = idle_is_honest(make, shape, RenderConfig::default(), &steps).unwrap();
    assert_eq!(summary.skipped, 19, "{summary:?}");
    let published = || {
        let session = Publisher::new(stopped_on(2.25));
        let publisher = session.clone();
        let node = Lfo::<f64>::synced(LfoWave::Sine, &session, BeatDuration::new(1.0)).0;
        (Instance::new(node), move || {
            publisher.publish(stopped_on(2.75));
        })
    };
    change_while_skipped_is_heard(
        published,
        shape,
        RenderConfig::default(),
        Gap::new(400),
        1e-12,
    )
    .unwrap();
    let written = || {
        let session = Publisher::new(stopped_on(2.25));
        let (node, controls) = Lfo::<f64>::synced(LfoWave::Sine, &session, BeatDuration::new(1.0));
        let division = controls.division;
        (Instance::new(node), move || {
            division.store(BeatDuration::new(2.0));
        })
    };
    change_while_skipped_is_heard(
        written,
        shape,
        RenderConfig::default(),
        Gap::new(400),
        1e-12,
    )
    .unwrap();
}

/// An LFO whose rate moves before every block.
fn moving<F: Float>() -> Instance<F> {
    let (node, controls) = lfo::<F>(LfoWave::Sawtooth, 100.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .rate
            .store(Hz::new(20.0 + (block % 7) as f64 * 90.0));
    })
}

fn every_check<F: Float>(config: RenderConfig) {
    writes_every_output_sample(moving::<F>, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(moving::<F>, SHAPE, config).unwrap();
    silent_control_equals_knob(moving::<F>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(moving::<F>, SHAPE, config).unwrap();
    process_does_not_allocate(moving::<F>, SHAPE, config).unwrap();
}

#[test]
fn the_lfo_passes_the_checks_at_f32_and_f64() {
    every_check::<f32>(RenderConfig::default());
    every_check::<f64>(RenderConfig::default());
}

#[test]
fn the_lfo_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        every_check::<f32>(RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        ));
    }
}

#[test]
fn the_two_widths_play_the_same_lfo_stream() {
    f32_agrees_with_f64(
        moving::<f32>,
        moving::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

#[test]
fn a_noise_driven_lfo_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    const FRAMES: usize = 8_704;
    let play = |block: usize| {
        let step = InputBlock::new(block, Source::Silence, Source::Noise(1.0));
        played(moving_free(), SHAPE, &vec![step; FRAMES / block])
    };
    let whole = play(64);
    for block in [1, 17, 512] {
        assert_same_bits(&whole, &play(block), &format!("block {block}"));
    }
}

fn moving_free() -> Instance<f64> {
    Instance::new(lfo::<f64>(LfoWave::Triangle, RATE_HZ).0)
}

#[test]
fn the_ports_are_the_rate_input_then_the_output() {
    let (mut node, _) = lfo::<f32>(LfoWave::Sine, 1.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.audio_inputs().len(), 1);
    assert_eq!(declaration.audio_outputs().len(), 1);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn an_lfo_first_called_mid_stream_takes_the_rate_written_before_that_call() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || {
                let (node, controls) = lfo::<f64>(LfoWave::Sine, RATE_HZ);
                Instance::new(node).with_tweak_at(0, move || {
                    controls.rate.store(Hz::new(317.0));
                })
            },
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
