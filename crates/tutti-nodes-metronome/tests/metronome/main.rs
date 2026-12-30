//! The metronome: the frames and kinds of its clicks under constructed transports, against the dsp's
//! click voice triggered on the frames the transport gives each beat, and the checks every node
//! passes.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use arc_lend::Publisher;
use core::num::NonZeroU32;
use tutti_buffers::Float;
use tutti_dsp_synthesis::{Click, ClickKind};
use tutti_graph_contract::Counting;
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::rendered_every_block as play_blocks;
use tutti_nodes_contract::script;
use tutti_nodes_metronome::tutti_timeline::{At, Command, LoopRegion, Playback, Transport};
use tutti_nodes_metronome::{
    ClickControls, CountIn, Metronome, MetronomeControls, TransportPublisher,
};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_units::{Beat, Bpm, Db, Frame, SampleRate, Samples};

mod transport_rate;

#[global_allocator]
static ALLOC: Counting = Counting;

/// The frames of a block of the renders here.
const BLOCK: usize = 500;

/// The frames of a quarter note at 120 BPM and 48 kHz.
const BEAT: u64 = 24_000;

/// The level control input alone.
const SHAPE: Shape = Shape::new(0, 1);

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
fn render(node: Metronome<f64>, frames: u64, before: impl FnMut(u64)) -> Vec<f64> {
    render_from(node, 0, frames, before)
}

/// [`render`], the node first called on the frame `from`, to the frame `to`.
fn render_from(
    mut node: Metronome<f64>,
    from: u64,
    to: u64,
    mut before: impl FnMut(u64),
) -> Vec<f64> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let level = rig.declaration().audio_inputs().iter().next().unwrap().0;
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let mut samples = Vec::new();
    for start in (from..to).step_by(BLOCK) {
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
    Metronome::new(Publisher::new(transport)).0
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
fn a_metronome_given_the_transport_publisher_follows_its_commands() {
    let mut song = TransportPublisher::new(constant(MeterMap::default()));
    let node = Metronome::<f64>::new(&song).0;
    let play = Command::Play { at: At::NextBlock };
    song.command(play, Frame::ZERO).unwrap();
    let out = render(node, 2 * BEAT, |_| {});
    assert_clicks(&out, &[(0, A), (BEAT, N)]);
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
        let (node, controls) = Metronome::<f64>::new(Publisher::new(song.clone()));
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
    Instance::new(Metronome::new(Publisher::new(song)).0)
}

#[test]
fn the_metronome_passes_the_checks() {
    let config = RenderConfig::default();
    writes_every_output_sample(fast::<f64>, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(fast::<f64>, SHAPE, config).unwrap();
    silent_control_equals_knob(fast::<f64>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(fast::<f64>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(fast::<f32>, SHAPE, config).unwrap();
    f32_agrees_with_f64(fast::<f32>, fast::<f64>, SHAPE, config, None, 1e-6).unwrap();
    process_does_not_allocate(fast::<f64>, SHAPE, config).unwrap();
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
    let steps: Vec<InputBlock> = script(700, 50, Source::Silence, Source::Silence);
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

fn bars(count: u32) -> NonZeroU32 {
    NonZeroU32::new(count).unwrap()
}

/// A metronome on `song` with `count_in` published.
fn counting(song: &Publisher<Transport>, count_in: CountIn) -> Metronome<f64> {
    let (node, controls) = Metronome::<f64>::new(song);
    controls.count_in.set(Some(count_in));
    node
}

/// Two bars of 3/4 before the start, each accented, then the song's own clicks.
#[test]
fn a_count_in_clicks_whole_bars_up_to_the_play_start() {
    let meter = MeterMap::new([MeterChange::new(Beat::ZERO, time(3, 4))]).unwrap();
    // Stopped part way into a bar: the count is still of whole bars.
    let stopped = constant(meter)
        .with_playback(Playback::Stopped {
            beat: Beat::new(1.0),
        })
        .unwrap();
    let length = CountIn::length(&stopped, bars(2)).unwrap();
    assert_eq!(length, Samples::new(6 * BEAT as usize));
    // The count begins two beats into the render, with nothing before it.
    let play_at = 1_000 + 8 * BEAT;
    let count_in = CountIn {
        play_at: Frame::new(play_at),
        bars: bars(2),
    };
    let song = Publisher::new(stopped.clone());
    let out = render(counting(&song, count_in), play_at + 3 * BEAT, |frame| {
        if frame == play_at {
            song.publish(play(stopped.clone(), play_at, 1.0));
        }
    });
    // Beat 1 of 3/4 is the second of its bar, and beat 3 the first of the next.
    let kinds = [A, N, N, A, N, N, N, N, A];
    let clicks: Vec<_> = (0..)
        .map(|beat| 1_000 + (2 + beat) * BEAT)
        .zip(kinds)
        .collect();
    assert_clicks(&out, &clicks);
}

/// The beats of a count are the tempo's and the signature's at the start beat, a fraction of a
/// frame included.
#[test]
fn a_count_in_takes_the_tempo_and_the_beat_of_the_start() {
    // 7/8 at 88 BPM: an eighth is 16 363.63... frames.
    let meter = MeterMap::new([MeterChange::new(Beat::ZERO, time(7, 8))]).unwrap();
    let stopped = transport(TempoMap::constant(bpm(88.0)), meter);
    let span = 48_000.0 * 30.0 / 88.0;
    let length = CountIn::length(&stopped, bars(1)).unwrap();
    assert_eq!(length, Samples::new((7.0 * span) as usize));
    let play_at = length.get() as u64;
    let count_in = CountIn {
        play_at: Frame::new(play_at),
        bars: bars(1),
    };
    let song = Publisher::new(stopped);
    let out = render(counting(&song, count_in), 130_000, |_| {});
    let clicks: Vec<_> = (1..=7)
        .rev()
        .map(|before| play_at - (f64::from(before) * span) as u64)
        .zip([A, N, N, N, N, N, N])
        .collect();
    assert_eq!(clicks[0].0, 0);
    // The transport never starts: nothing past the play start.
    assert_clicks(&out, &clicks);
}

/// A transport published early with its start ahead counts in the same way, and a count-in
/// called off gives no more clicks.
#[test]
fn a_count_in_runs_up_to_a_start_published_ahead_and_none_calls_it_off() {
    let count_in = CountIn {
        play_at: Frame::new(4 * BEAT),
        bars: bars(1),
    };
    let song = Publisher::new(play(constant(MeterMap::default()), 4 * BEAT, 0.0));
    let out = render(counting(&song, count_in), 6 * BEAT, |_| {});
    let kinds = [A, N, N, N, A, N];
    let clicks: Vec<_> = (0..).map(|beat| beat * BEAT).zip(kinds).collect();
    assert_clicks(&out, &clicks);

    let song = Publisher::new(stopped_at(0.0));
    let (node, controls) = Metronome::<f64>::new(&song);
    controls.count_in.set(Some(count_in));
    let out = render(node, 6 * BEAT, |frame| {
        if frame == BEAT + 500 {
            controls.count_in.set(None);
        }
    });
    assert_clicks(&out, &[(0, A), (BEAT, N)]);
}

/// A metronome added part way through a click gives the rest of it, sample for sample, whether
/// the click is the song's or a count's.
#[test]
fn a_metronome_added_part_way_through_a_click_gives_the_rest_of_it() {
    let song = play(constant(MeterMap::default()), 0, 0.0);
    let count_in = CountIn {
        play_at: Frame::new(4 * BEAT),
        bars: bars(1),
    };
    for from in [500, 1_000, BEAT + 1_000, BEAT + 2_000] {
        let whole = render(metronome(song.clone()), 3 * BEAT, |_| {});
        let late = render_from(metronome(song.clone()), from, 3 * BEAT, |_| {});
        assert_eq!(late, whole[from as usize..][..late.len()], "song, {from}");

        let stopped = Publisher::new(stopped_at(0.0));
        let whole = render(counting(&stopped, count_in), 3 * BEAT, |_| {});
        let late = render_from(counting(&stopped, count_in), from, 3 * BEAT, |_| {});
        assert_eq!(late, whole[from as usize..][..late.len()], "count, {from}");
    }
    // Part way through the click from frame 0, and not silent.
    let late = render_from(metronome(song), 500, 1_000, |_| {});
    assert!(late.iter().any(|&y| y != 0.0));
}

/// A skipped metronome wakes for a count-in, and is not skipped while one is to come.
#[test]
fn a_skipped_metronome_wakes_for_a_count_in() {
    let make = || {
        let (node, controls) = Metronome::<f64>::new(Publisher::new(stopped_at(0.0)));
        Instance::new(node).with_tweak_at(10_000, move || {
            controls.count_in.set(Some(CountIn {
                play_at: Frame::new(10_000 + 4 * BEAT),
                bars: bars(1),
            }));
        })
    };
    let steps: Vec<InputBlock> = script(2_500, 50, Source::Silence, Source::Silence);
    let config = RenderConfig::default();
    let honoured = render_honouring_idle(make(), SHAPE, config, &steps);
    let called = play_blocks(make(), SHAPE, config, &steps);
    assert_eq!(honoured.blocks, called);
    // The count's second beat, 24 000 frames after the publication.
    assert!(called[680].iter().any(|&y| y != 0.0), "no second click");
    // The 200 blocks before the publication, but the click length, and those past the start.
    assert!(
        (170..=200 + 2_500 - 2_120).contains(&honoured.skipped),
        "{} blocks skipped",
        honoured.skipped
    );
}

#[test]
fn a_count_in_is_pending_until_a_block() {
    let (mut node, controls) = Metronome::<f64>::new(Publisher::new(stopped_at(0.0)));
    let count_in = CountIn {
        play_at: Frame::new(48_000),
        bars: NonZeroU32::MIN,
    };
    let before = controls.count_in.set(Some(count_in));
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    assert!(!controls.count_in.running().generation.has_reached(before));
    let level = rig.declaration().audio_inputs().indices::<1>().unwrap()[0];
    let mut block = |number: u64| {
        rig.silence_audio_input(level);
        let at = OutputFrame::new(Frame::new(64 * number), Alignment::ZERO, Arrival::ZERO);
        tutti_nodes_contract::allocates_nothing(|| rig.run(Samples::new(64), at)).unwrap();
    };
    block(0);
    assert!(controls.count_in.running().generation.has_reached(before));
    let after = controls.count_in.set(None);
    assert!(!controls.count_in.running().generation.has_reached(after));
    block(1);
    assert!(controls.count_in.running().generation.has_reached(after));
}
