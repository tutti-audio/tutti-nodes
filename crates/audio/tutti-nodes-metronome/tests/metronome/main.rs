//! The metronome: the frames and kinds of its clicks under constructed transports, against the dsp's
//! click voice triggered on the frames the transport gives each beat, and the checks every node
//! passes.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;
use tutti_buffers::Float;
use tutti_dsp_synthesis::{Click, ClickKind};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, f32_agrees_with_f64, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render as play_blocks,
    render_honouring_idle, script, silent_control_equals_cell, writes_every_output_sample,
};
use tutti_nodes_metronome::tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_nodes_metronome::{ClickControls, Metronome, MetronomeControls, Publisher};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_units::{Beat, Bpm, Db, Frame, SampleRate, Samples};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

/// The frames of a block of the renders here.
const BLOCK: usize = 500;

/// The frames of a quarter note at 120 BPM and 48 kHz.
const BEAT: u64 = 24_000;

/// The level control input alone.
const SHAPE: Shape = Shape {
    signals: 0,
    controls: 1,
};

fn bpm(tempo: f64) -> Bpm {
    Bpm::new(tempo).unwrap()
}

fn time(beats: u32, note: u32) -> TimeSignature {
    TimeSignature::from_numbers(beats, note).unwrap()
}

/// `tempo` and `meter`, stopped on beat 0, at 48 kHz.
fn transport(tempo: TempoMap, meter: MeterMap) -> Transport {
    Transport::new(tempo, meter, SampleRate::HZ_48000, Samples::new(4096))
}

fn constant(meter: MeterMap) -> Transport {
    transport(TempoMap::constant(bpm(120.0)), meter)
}

/// `transport`, playing from `beat` on the frame `since`.
fn play(transport: Transport, since: u64, beat: f64) -> Transport {
    transport
        .with_playback(Playback::Playing {
            since: Frame::new(since),
            from: Beat::new(beat),
            recording: false,
        })
        .unwrap()
}

fn stopped_at(beat: f64) -> Transport {
    constant(MeterMap::default())
        .with_playback(Playback::Stopped {
            beat: Beat::new(beat),
        })
        .unwrap()
}

/// The output of `node` over `frames` frames from frame 0 of the graph's outputs, `before` run
/// before the block at each frame it is given.
fn render(mut node: Metronome<f64>, frames: u64, mut before: impl FnMut(u64)) -> Vec<f64> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let level = rig.declaration().audio_inputs().iter().next().unwrap().0;
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let mut samples = Vec::new();
    for start in (0..frames).step_by(BLOCK) {
        before(start);
        rig.silence_audio_input(level);
        let output = OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(BLOCK), output).unwrap();
        samples.extend_from_slice(&rig.audio_output(out).plane(0)[..BLOCK]);
    }
    samples
}

fn metronome(transport: Transport) -> Metronome<f64> {
    Metronome::new(&Publisher::new(transport)).0
}

/// The dsp's click voice over `frames` frames, triggered on each frame of `clicks`.
fn voice(clicks: &[(u64, ClickKind)], frames: u64) -> Vec<f64> {
    let mut click = Click::new(SampleRate::HZ_48000, ClickControls::DEFAULT);
    let mut next = clicks.iter().peekable();
    (0..frames)
        .map(|frame| {
            if let Some(&&(_, kind)) = next.peek().filter(|(at, _)| *at == frame) {
                next.next();
                click.trigger(kind);
            }
            click.tick::<f64>()
        })
        .collect()
}

#[track_caller]
fn assert_clicks(got: &[f64], clicks: &[(u64, ClickKind)]) {
    let want = voice(clicks, got.len() as u64);
    if let Some(n) = (0..got.len()).find(|&n| got[n].to_bits() != want[n].to_bits()) {
        panic!("frame {n}: got {}, want {}", got[n], want[n]);
    }
}

const A: ClickKind = ClickKind::Accent;
const N: ClickKind = ClickKind::Normal;

#[test]
fn each_click_starts_on_the_frame_its_beat_is_reached_under_a_tempo_ramp() {
    let tempo = TempoMap::new([
        TempoPoint::ramp_beats(Beat::ZERO, bpm(90.0)),
        TempoPoint::step(Beat::new(8.0), bpm(200.0)),
    ])
    .unwrap();
    let song = play(transport(tempo, MeterMap::default()), 0, 0.0);
    let frames = 200_000;
    let clicks: Vec<(u64, ClickKind)> = (0..)
        .map(|beat| {
            let frame = song.next_frame_at(Beat::new(f64::from(beat)), Frame::ZERO);
            (frame.unwrap().get(), if beat % 4 == 0 { A } else { N })
        })
        .take_while(|&(frame, _)| frame < frames)
        .collect();
    // The beats are not evenly spaced, and past the ramp there are some.
    assert!(clicks.len() > 9, "{clicks:?}");
    assert_ne!(clicks[1].0 - clicks[0].0, clicks[2].0 - clicks[1].0);
    assert_clicks(&render(metronome(song), frames, |_| {}), &clicks);
}

#[test]
fn the_accent_is_on_the_first_beat_of_each_bar_through_a_change_of_meter() {
    let meter = MeterMap::new([
        MeterChange::new(Beat::ZERO, time(3, 4)),
        MeterChange::new(Beat::new(6.0), time(4, 4)),
    ])
    .unwrap();
    let out = render(metronome(play(constant(meter), 0, 0.0)), 15 * BEAT, |_| {});
    let kinds = [A, N, N, A, N, N, A, N, N, N, A, N, N, N, A];
    let clicks: Vec<_> = (0..).map(|beat| beat * BEAT).zip(kinds).collect();
    assert_clicks(&out, &clicks);
}

#[test]
fn a_beat_is_the_meters_and_a_change_off_the_quarter_note_starts_a_bar() {
    // 7/8 from beat 1: an eighth is 12 000 frames. 2/4 from beat 4.5, a bar of 7/8 later.
    let meter = MeterMap::new([
        MeterChange::new(Beat::ZERO, time(1, 4)),
        MeterChange::new(Beat::new(1.0), time(7, 8)),
        MeterChange::new(Beat::new(4.5), time(2, 4)),
    ])
    .unwrap();
    let out = render(metronome(play(constant(meter), 0, 0.0)), 6 * BEAT, |_| {});
    let half = BEAT / 2;
    let mut clicks = vec![(0, A), (BEAT, A)];
    clicks.extend((3..9).map(|eighth| (eighth * half, N)));
    clicks.extend([(9 * half, A), (11 * half, N)]);
    assert_clicks(&out, &clicks);
}

#[test]
fn a_loop_wrap_clicks_on_the_loop_starts_beat_and_a_seek_on_the_beat_it_lands_on() {
    // Beats 1 to 2.5: the wrap comes 60 000 frames in, and every 36 000 frames after.
    let song = constant(MeterMap::default())
        .with_loop(Some(
            LoopRegion::new(Beat::new(1.0), Beat::new(2.5)).unwrap(),
        ))
        .unwrap();
    let session = Publisher::new(play(song, 0, 0.0));
    let out = render(Metronome::new(&session).0, 144_000, |frame| {
        if frame == 110_000 {
            // Off any beat of the song before: beat 0 on frame 110 000.
            session.publish(play(constant(MeterMap::default()), frame, 0.0));
        }
    });
    let clicks = [
        (0, A),
        (24_000, N),
        (48_000, N),
        (60_000, N),
        (84_000, N),
        (96_000, N),
        (110_000, A),
        (134_000, N),
    ];
    assert_clicks(&out, &clicks);
}

#[test]
fn a_loop_wrap_into_another_meter_takes_the_beats_of_that_meter_from_the_wrap() {
    // 7/8 up to beat 3.5, 4/4 after; the loop from beat 0.5 to beat 4.01 wraps 96 240 frames in,
    // inside a block, onto an eighth of 7/8 that is no quarter note.
    let meter = MeterMap::new([
        MeterChange::new(Beat::ZERO, time(7, 8)),
        MeterChange::new(Beat::new(3.5), time(4, 4)),
    ])
    .unwrap();
    let song = constant(meter)
        .with_loop(Some(
            LoopRegion::new(Beat::new(0.5), Beat::new(4.01)).unwrap(),
        ))
        .unwrap();
    let out = render(metronome(play(song, 0, 0.0)), 120_000, |_| {});
    let half = BEAT / 2;
    let mut clicks = vec![(0, A)];
    clicks.extend((1..7).map(|eighth| (eighth * half, N)));
    clicks.push((7 * half, A));
    clicks.extend([(96_240, N), (96_240 + half, N)]);
    assert_clicks(&out, &clicks);
}

#[test]
fn a_stopped_transport_gives_no_click_and_a_click_rings_out_at_a_stop() {
    let out = render(metronome(stopped_at(0.0)), 3 * BEAT, |_| {});
    assert!(out.iter().all(|&y| y == 0.0));
    let session = Publisher::new(play(constant(MeterMap::default()), 0, 0.0));
    let out = render(Metronome::new(&session).0, 3 * BEAT, |frame| {
        if frame == 500 {
            session.publish(stopped_at(0.0));
        }
    });
    // The 30 ms click from frame 0 goes on past the stop, and nothing follows it.
    assert!(out[500..1_440].iter().any(|&y| y != 0.0));
    assert_clicks(&out, &[(0, A)]);
}

#[test]
fn the_level_scales_the_clicks_and_the_floor_is_silence() {
    let song = play(constant(MeterMap::default()), 0, 0.0);
    let unity = render(metronome(song.clone()), BEAT, |_| {});
    for (level, gain) in [(-6.0, 10f64.powf(-0.3)), (Db::FLOOR.get(), 0.0)] {
        let (node, controls) = Metronome::<f64>::new(&Publisher::new(song.clone()));
        controls.level.store(Db::new(level));
        let out = render(node, BEAT, |_| {});
        // Past the 16 frames the level takes to get there.
        for n in 16..out.len() {
            assert!((out[n] - gain * unity[n]).abs() < 1e-12, "frame {n}");
        }
    }
    assert!(unity.iter().any(|&y| y.abs() > 0.5));
    assert_eq!(MetronomeControls::MIN, Db::FLOOR);
}

/// A metronome with a click every 750 frames, inside the frames the checks render.
fn fast<F: Float>() -> Instance<F> {
    let tempo = TempoMap::constant(bpm(3_840.0));
    let song = play(transport(tempo, MeterMap::default()), 0, 0.0);
    Instance::new(Metronome::new(&Publisher::new(song)).0)
}

#[test]
fn the_metronome_passes_the_checks() {
    let config = RenderConfig::default();
    writes_every_output_sample(fast::<f64>, SHAPE, config);
    non_finite_input_does_not_latch(fast::<f64>, SHAPE, config);
    silent_control_equals_cell(fast::<f64>, SHAPE, config);
    output_does_not_depend_on_the_cut(fast::<f64>, SHAPE, config);
    output_does_not_depend_on_the_cut(fast::<f32>, SHAPE, config);
    f32_agrees_with_f64(fast::<f32>, fast::<f64>, SHAPE, config, 1e-6);
    process_does_not_allocate(fast::<f64>, SHAPE, config);
    let (declaration, _) = prepare_alone(&mut metronome(stopped_at(0.0)), &config).unwrap();
    assert_eq!(declaration.audio_outputs().len(), 1);
}

#[test]
fn a_stopped_metronome_is_skipped_and_a_publication_wakes_it() {
    // Playing, stopped, playing again from frame 30 000: blocks of 50 frames.
    let make = || {
        let session = Publisher::new(play(constant(MeterMap::default()), 0, 0.0));
        let (stop, start) = (session.clone(), session.clone());
        Instance::new(Metronome::<f64>::new(&session).0)
            .with_tweak_at(5_000, move || stop.publish(stopped_at(0.0)))
            .with_tweak_at(30_000, move || {
                start.publish(play(constant(MeterMap::default()), 30_000, 0.0));
            })
    };
    let steps: Vec<Step> = script(700, 50, Source::Silence, Source::Silence);
    let config = RenderConfig::default();
    let honoured = render_honouring_idle(make(), SHAPE, config, &steps);
    let called = play_blocks(make(), SHAPE, config, &steps);
    assert_eq!(honoured.blocks, called);
    assert!(
        called[600].iter().any(|&y| y != 0.0),
        "no click once playing again"
    );
    // Frames 5 000 to 30 000 are stopped, and the click length is 1 440 frames.
    assert!(
        (450..=480).contains(&honoured.skipped),
        "{} blocks skipped",
        honoured.skipped
    );
}
