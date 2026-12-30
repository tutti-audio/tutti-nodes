//! The synced LFO: the phase of the song position under constructed transports.

use arc_lend::Publisher;
use std::f64::consts::TAU;
use tutti_graph_node::testing::prepare_alone;

use tutti_buffers::Float;
use tutti_graph_contract::{
    Instance, Shape, f32_agrees_with_f64, output_does_not_depend_on_the_cut,
    process_does_not_allocate, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_nodes_contract::assert_near;
use tutti_nodes_modulation::tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_nodes_modulation::{Lfo, LfoWave};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

/// The frames of a block of the renders here, off the control grid.
const BLOCK: usize = 500;

/// The frames of a beat at 120 BPM and 48 kHz.
const BEAT: u64 = 24_000;

fn bpm(tempo: f64) -> Bpm {
    Bpm::new(tempo).unwrap()
}

/// `tempo` and `meter`, stopped on beat 0, at 48 kHz.
fn transport(tempo: TempoMap, meter: MeterMap) -> Transport {
    Transport::new(tempo, meter, SampleRate::HZ_48000, Samples::new(4096))
}

fn stopped_at(beat: f64) -> Transport {
    transport(TempoMap::constant(bpm(120.0)), MeterMap::default())
        .with_playback(Playback::Stopped {
            beat: Beat::new(beat),
        })
        .unwrap()
}

/// `transport`, playing from `beat` on the frame `since`.
fn play(transport: Transport, since: u64, beat: f64) -> Transport {
    transport
        .with_playback(Playback::Playing {
            since: Frame::new(since),
            from: Beat::new(beat),
        })
        .unwrap()
}

fn playing(tempo: f64) -> Transport {
    let tempo = TempoMap::constant(bpm(tempo));
    play(transport(tempo, MeterMap::default()), 0, 0.0)
}

fn sine<F: Float>(transport: &Publisher<Transport>, beats: f64) -> Lfo<F> {
    Lfo::synced(LfoWave::Sine, transport, BeatDuration::new(beats)).0
}

/// The wave of `node` over `frames` frames from frame 0 of the graph's outputs, `before` run before
/// the block at each frame it is given.
fn render(mut node: Lfo<f64>, frames: u64, mut before: impl FnMut(u64)) -> Vec<f64> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let mut wave = Vec::new();
    for start in (0..frames).step_by(BLOCK) {
        before(start);
        let output = OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(BLOCK), output).unwrap();
        wave.extend_from_slice(&rig.audio_output(out).plane(0)[..BLOCK]);
    }
    wave
}

/// The sine at `cycles`.
fn at(cycles: f64) -> f64 {
    (TAU * cycles).sin()
}

#[track_caller]
fn assert_value(wave: &[f64], frame: u64, cycles: f64) {
    assert_near(
        wave[frame as usize],
        at(cycles),
        1e-9,
        &format!("the wave at frame {frame}"),
    );
}

#[test]
fn the_phase_is_zero_on_each_grid_lines_frame() {
    let session = playing(120.0);
    let wave = render(
        sine(&Publisher::new(session.clone()), 1.0),
        5 * BEAT,
        |_| {},
    );
    let grid = BeatDuration::new(1.0);
    let mut from = Frame::ZERO;
    for line in 0..5 {
        let frame = session.next_grid_frame(grid, from).unwrap();
        assert_eq!(frame.get(), line * BEAT);
        assert_value(&wave, frame.get(), 0.0);
        assert_value(&wave, frame.get() + BEAT / 4, 0.25);
        from = Frame::new(frame.get() + 1);
    }
}

#[test]
fn between_frames_each_cycle_starts_on_the_first_frame_past_its_line() {
    // 130 BPM at 48 kHz is 22 153.846 frames a beat.
    let session = playing(130.0);
    let wave = render(
        sine(&Publisher::new(session.clone()), 1.0),
        10 * BEAT,
        |_| {},
    );
    let mut from = Frame::new(1);
    for _ in 0..8 {
        let frame = session
            .next_grid_frame(BeatDuration::new(1.0), from)
            .unwrap()
            .get() as usize;
        assert!(wave[frame - 1] < 0.0, "before the line at frame {frame}");
        // Exactly the start of the cycle, and not the little way past the line the frame is.
        assert_eq!(wave[frame], 0.0, "at frame {frame}");
        from = Frame::new(frame as u64 + 1);
    }
}

#[test]
fn the_cycles_keep_to_the_lines_through_a_tempo_change() {
    // 120 BPM to beat 2, frame 48000, and 150 BPM after: 19 200 frames a beat.
    let tempo = TempoMap::new([
        TempoPoint::step(Beat::ZERO, bpm(120.0)),
        TempoPoint::step(Beat::new(2.0), bpm(150.0)),
    ])
    .unwrap();
    let session = play(transport(tempo, MeterMap::default()), 0, 0.0);
    let wave = render(sine(&Publisher::new(session), 1.0), 5 * BEAT, |_| {});
    for (line, frame) in [0, 24_000, 48_000, 67_200, 86_400].into_iter().enumerate() {
        assert_value(&wave, frame, line as f64);
    }
    assert_value(&wave, 48_000 + 4_800, 0.25);
}

#[test]
fn a_loop_wrap_puts_the_phase_back_at_the_loop_starts() {
    // The loop from beat 0.25 to beat 1.5 wraps on frame 36000 and each 30000 frames after.
    let session = transport(TempoMap::constant(bpm(120.0)), MeterMap::default())
        .with_loop(LoopRegion::new(Beat::new(0.25), Beat::new(1.5)))
        .unwrap();
    let session = play(session, 0, 0.0);
    let wave = render(sine(&Publisher::new(session), 1.0), 4 * BEAT, |_| {});
    assert_value(&wave, 35_999, 35_999.0 / BEAT as f64);
    assert_value(&wave, 36_000, 0.25);
    assert_value(&wave, 66_000, 0.25);
    assert_value(&wave, 66_000 + BEAT / 4, 0.5);
}

#[test]
fn a_stopped_transport_holds_the_phase_of_its_position() {
    let wave = render(sine(&Publisher::new(stopped_at(2.25)), 1.0), BEAT, |_| {});
    assert!(wave.iter().all(|&y| (y - 1.0).abs() < 1e-12));
}

#[test]
fn a_publication_takes_the_phase_to_the_new_position() {
    let session = Publisher::new(stopped_at(2.25));
    let wave = render(sine(&session, 1.0), 40 * BLOCK as u64, |frame| {
        if frame == 10 * BLOCK as u64 {
            session.publish(stopped_at(2.75));
        }
        if frame == 20 * BLOCK as u64 {
            session.publish(play(stopped_at(0.0), frame, 7.75));
        }
    });
    assert_value(&wave, 4_999, 0.25);
    assert_value(&wave, 5_000, 0.75);
    assert_value(&wave, 9_999, 0.75);
    assert_value(&wave, 10_000, 0.75);
    assert_value(&wave, 10_000 + BEAT / 4, 0.0);
}

#[test]
fn a_meter_change_off_the_grid_starts_a_cycle() {
    // 4/4, 7/8 from beat 4 and 4/4 again from beat 7.5: the quarter-note lines from there are at
    // 7.5, 8.5 and so on.
    let time = |a, b| TimeSignature::from_numbers(a, b).unwrap();
    let meter = MeterMap::new([
        MeterChange::new(Beat::ZERO, time(4, 4)),
        MeterChange::new(Beat::new(4.0), time(7, 8)),
        MeterChange::new(Beat::new(7.5), time(4, 4)),
    ])
    .unwrap();
    let session = play(transport(TempoMap::constant(bpm(120.0)), meter), 0, 0.0);
    let wave = render(
        sine(&Publisher::new(session.clone()), 1.0),
        10 * BEAT,
        |_| {},
    );
    let line = session
        .next_grid_frame(BeatDuration::new(1.0), Frame::new(7 * BEAT + 1))
        .unwrap()
        .get();
    assert_eq!(line, 180_000, "the line at beat 7.5");
    for frame in [line, line + BEAT] {
        assert_near(wave[frame as usize], 0.0, 1e-9, "the start of a cycle");
        assert_near(wave[(frame + BEAT / 4) as usize], 1.0, 1e-9, "its crest");
    }
}

#[test]
fn a_length_written_is_taken_at_the_next_grid_point() {
    let session = Publisher::new(playing(120.0));
    let (node, controls) = Lfo::synced(LfoWave::Sine, &session, BeatDuration::new(1.0));
    // 1500 is off the grid of 16 frames: the point after it is 1504.
    let wave = render(node, 8 * BLOCK as u64, |frame| {
        if frame == 3 * BLOCK as u64 {
            controls.division.store(BeatDuration::new(0.5));
        }
    });
    let whole = |frame: u64| frame as f64 / BEAT as f64;
    assert_value(&wave, 1_503, whole(1_503));
    assert_value(&wave, 1_504, 2.0 * whole(1_504));
    assert_value(&wave, 3_999, 2.0 * whole(3_999));
}

#[test]
fn a_random_wave_takes_the_value_of_its_place_in_the_song() {
    // A loop of the first two beats, a new value each beat.
    let session = transport(TempoMap::constant(bpm(120.0)), MeterMap::default())
        .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(2.0)))
        .unwrap();
    let session = Publisher::new(play(session, 0, 0.0));
    let wave = LfoWave::SampleAndHold { seed: 5 };
    let (node, _) = Lfo::synced(wave, &session, BeatDuration::new(1.0));
    let wave = render(node, 6 * BEAT, |_| {});
    let middle = |beat: u64| wave[(beat * BEAT + BEAT / 2) as usize];
    assert_ne!(middle(0), middle(1));
    for lap in 1..3 {
        assert_eq!(middle(2 * lap), middle(0));
        assert_eq!(middle(2 * lap + 1), middle(1));
    }
}

#[test]
fn a_synced_lfo_passes_the_checks() {
    const SHAPE: Shape = Shape::new(0, 0);
    fn make<F: Float>() -> Instance<F> {
        let tempo = TempoMap::constant(bpm(150.0));
        let session = play(transport(tempo, MeterMap::default()), 0, 0.0);
        Instance::new(sine::<F>(&Publisher::new(session), 1.0 / 64.0))
    }
    let config = RenderConfig::default();
    writes_every_output_sample(make::<f64>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make::<f64>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make::<f32>, SHAPE, config).unwrap();
    f32_agrees_with_f64(make::<f32>, make::<f64>, SHAPE, config, None, 1e-6).unwrap();
    process_does_not_allocate(make::<f64>, SHAPE, config).unwrap();
    let (declaration, _) = prepare_alone(
        &mut sine::<f64>(&Publisher::new(playing(120.0)), 1.0),
        &config,
    )
    .unwrap();
    assert!(declaration.audio_inputs().is_empty());
}
