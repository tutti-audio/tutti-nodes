//! The synced feedback delay: as long as its note at the transport's tempo, gliding to a new one, and
//! the contract of every node under a published transport.

use arc_lend::Publisher;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_delay_line::{DelayTime, NoteTimes};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_music::NoteDuration;
use tutti_music::NoteValue;
use tutti_nodes_contract::{
    Instance, Shape, SkipWrite, Source, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_cell, write_while_skipped_is_heard, writes_every_output_sample,
};
use tutti_nodes_delay::FeedbackDelay;
use tutti_nodes_delay::tutti_timeline::{Playback, Transport};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_units::{Beat, Bpm, Feedback, Frame, SampleRate, Samples, Seconds};

use crate::support::{assert_near, script};

/// One signal input and the feedback control input.
const SHAPE: Shape = Shape {
    signals: 1,
    controls: 1,
};

/// The frames of a block of the renders here.
const BLOCK: usize = 480;

/// The frames of delay a time glides by in one frame: the dsp's `DELAY_SLEW`.
const SLEW: f64 = 0.125;

fn bpm(tempo: f64) -> Bpm {
    Bpm::new(tempo).unwrap()
}

/// `tempo`, stopped on beat 0, at 48 kHz.
fn stopped(tempo: TempoMap) -> Transport {
    let max_block = Samples::new(4096);
    Transport::new(tempo, Default::default(), SampleRate::HZ_48000, max_block)
}

/// `transport`, playing from beat 0 on frame 0.
fn playing(transport: Transport) -> Transport {
    transport
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .unwrap()
}

/// A constant `tempo`, playing.
fn at(tempo: f64) -> Transport {
    playing(stopped(TempoMap::constant(bpm(tempo))))
}

/// `first` BPM up to `beat` and `then` from it.
fn changing(first: f64, beat: f64, then: f64) -> TempoMap {
    TempoMap::new([
        TempoPoint::step(Beat::ZERO, bpm(first)),
        TempoPoint::step(Beat::new(beat), bpm(then)),
    ])
    .unwrap()
}

/// A mono delay of up to 2 s, as long as `note` under `transport`, at `feedback`.
fn delay<F: Float>(
    transport: &Publisher<Transport>,
    note: NoteDuration,
    feedback: f64,
) -> FeedbackDelay<F> {
    FeedbackDelay::synced(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(2.0)).unwrap(),
        transport,
        NoteTimes::linked(note),
        Feedback::new(feedback).unwrap(),
    )
    .unwrap()
    .0
}

/// The frames of delay at each frame of channel `channel` of `node`, from the frame `from` of the
/// graph's outputs on for `frames` frames, or `None` where nothing has come out yet. The input is a
/// ramp, so that what comes out at a frame says which frame it went in at. `before` runs before the
/// block of each frame it is given.
fn delays(
    mut node: FeedbackDelay<f64>,
    channel: usize,
    from: u64,
    frames: usize,
    mut before: impl FnMut(u64),
) -> Vec<Option<f64>> {
    let config = RenderConfig::default();
    let mut rig = NodeRig::prepare(&mut node, config).unwrap();
    let (signal, map) = rig.declaration().audio_inputs().iter().next().unwrap();
    let feedback = rig.declaration().audio_inputs().iter().nth(1).unwrap().0;
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let width = map.channels().count();
    let mut delays = Vec::new();
    for start in (0..frames).step_by(BLOCK) {
        before(from + start as u64);
        let mut input = rig.audio_input_mut(signal);
        for c in 0..width {
            for (i, x) in input.plane_mut(c)[..BLOCK].iter_mut().enumerate() {
                // Offset by one, so that silence is told from the first frame of the ramp.
                *x = (start + i + 1) as f64;
            }
        }
        rig.silence_audio_input(feedback);
        rig.run(
            Samples::new(BLOCK),
            OutputFrame::new(
                Frame::new(from + start as u64),
                Alignment::new(Samples::ZERO),
                Arrival::new(Samples::ZERO),
            ),
        )
        .unwrap();
        let output = rig.audio_output(out);
        for (i, &y) in output.plane(channel)[..BLOCK].iter().enumerate() {
            delays.push((y > 0.5).then(|| (start + i + 1) as f64 - y));
        }
    }
    delays
}

/// Panics unless every frame of `delays` in `range` is `frames` of delay.
fn assert_delay(delays: &[Option<f64>], range: std::ops::Range<usize>, frames: f64) {
    for n in range {
        let got = delays[n].unwrap_or_else(|| panic!("nothing came out at frame {n}"));
        assert_near(got, frames, 1e-6, &format!("the delay at frame {n}"));
    }
}

#[test]
fn a_synced_delay_is_its_note_at_the_tempo_and_glides_to_a_new_one() {
    // A quarter note is 24000 frames at 120 BPM and 19200 at 150 BPM.
    let transport = Publisher::new(at(120.0));
    let node = delay::<f64>(&transport, NoteDuration::QUARTER, 0.0);
    let change = 100 * BLOCK;
    let got = delays(node, 0, 0, 200 * BLOCK, |frame| {
        if frame == change as u64 {
            transport.publish(at(150.0));
        }
    });
    assert!(got[..24_000].iter().all(Option::is_none), "no echo before");
    assert_delay(&got, 24_000..change, 24_000.0);
    // 4800 frames of delay at an eighth of a frame a frame.
    let arrived = change + (4_800.0 / SLEW) as usize;
    assert_delay(&got, arrived..200 * BLOCK, 19_200.0);
    for n in change..arrived {
        let step = got[n - 1].unwrap() - got[n].unwrap();
        assert_near(step, SLEW, 1e-6, &format!("the glide at frame {n}"));
    }
}

#[test]
fn a_synced_delay_follows_a_tempo_change_along_the_song_at_its_output_frame() {
    // 120 BPM for four beats, 96000 frames, and 150 BPM after. The node is first called at frame
    // 48000 of the graph's outputs, so the change is 48000 frames into what it renders.
    let transport = Publisher::new(playing(stopped(changing(120.0, 4.0, 150.0))));
    let node = delay::<f64>(&transport, NoteDuration::QUARTER, 0.0);
    let got = delays(node, 0, 48_000, 220 * BLOCK, |_| {});
    let change = 48_000;
    assert_delay(&got, 24_000..change, 24_000.0);
    assert_delay(&got, change + 38_400 + 16..220 * BLOCK, 19_200.0);
}

#[test]
fn a_stopped_transport_gives_the_tempo_where_it_stands() {
    let transport = stopped(changing(120.0, 4.0, 150.0))
        .with_playback(Playback::Stopped {
            beat: Beat::new(8.0),
        })
        .unwrap();
    let node = delay::<f64>(&Publisher::new(transport), NoteDuration::QUARTER, 0.0);
    let got = delays(node, 0, 0, 60 * BLOCK, |_| {});
    assert_delay(&got, 19_200..60 * BLOCK, 19_200.0);
}

#[test]
fn a_publication_between_prepare_and_the_first_call_is_taken_at_once() {
    let transport = Publisher::new(at(120.0));
    let node = delay::<f64>(&transport, NoteDuration::QUARTER, 0.0);
    let mut published = false;
    let got = delays(node, 0, 0, 60 * BLOCK, |_| {
        if !published {
            transport.publish(at(150.0));
            published = true;
        }
    });
    assert_delay(&got, 19_200..60 * BLOCK, 19_200.0);
}

#[test]
fn a_time_cell_written_before_the_first_call_still_glides_from_the_built_time() {
    // The other side of the synced rule: a delay in seconds takes its cells in `prepare`, so a write
    // before a first call at frame 0 is a write like any other.
    let (node, controls) = FeedbackDelay::<f64>::new(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(2.0)).unwrap(),
        Seconds::new(1_000.0 / 48_000.0),
        Feedback::NEUTRAL,
    )
    .expect("a delay");
    let mut written = false;
    let got = delays(node, 0, 0, 40 * BLOCK, |_| {
        if !written {
            controls.time.store(Seconds::new(2_000.0 / 48_000.0));
            written = true;
        }
    });
    let early = got[2_000].unwrap();
    assert!((1_000.0..1_300.0).contains(&early), "{early}");
    assert_delay(&got, 1_000 * 8 + 16..40 * BLOCK, 2_000.0);
}

#[test]
fn each_channel_of_a_synced_delay_has_its_note() {
    let notes =
        NoteTimes::try_from(&[NoteDuration::QUARTER, NoteDuration::new(NoteValue::EIGHTH)][..])
            .unwrap();
    let transport = Publisher::new(at(120.0));
    let make = || {
        FeedbackDelay::<f64>::synced(
            ChannelMap::STEREO,
            DelayTime::new(Seconds::new(2.0)).unwrap(),
            &transport,
            notes,
            Feedback::NEUTRAL,
        )
        .unwrap()
        .0
    };
    assert_delay(
        &delays(make(), 0, 0, 80 * BLOCK, |_| {}),
        24_000..80 * BLOCK,
        24_000.0,
    );
    assert_delay(
        &delays(make(), 1, 0, 80 * BLOCK, |_| {}),
        12_000..80 * BLOCK,
        12_000.0,
    );
    let mono = FeedbackDelay::<f64>::synced(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(2.0)).unwrap(),
        &transport,
        notes,
        Feedback::NEUTRAL,
    );
    assert!(mono.is_err(), "two notes for one channel are refused");
}

/// A sixty-fourth note, 0.0625 beats: 1500 frames at 120 BPM, a ring-out a test can afford.
fn short() -> NoteDuration {
    NoteDuration::new(NoteValue::MAX)
}

/// [`delay`] of a short note in a line of 40 ms: the dsp's tail of a synced delay is that of the
/// longest delay its line holds.
fn short_delay<F: Float>(transport: &Publisher<Transport>) -> FeedbackDelay<F> {
    FeedbackDelay::synced(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(0.04)).unwrap(),
        transport,
        NoteTimes::linked(short()),
        Feedback::new(0.1).unwrap(),
    )
    .unwrap()
    .0
}

/// A node under a map whose tempo moves a few times in the first frames of a render.
fn moving<F: Float>() -> Instance<F> {
    let points = [120.0, 150.0, 96.0, 180.0]
        .iter()
        .enumerate()
        .map(|(i, &tempo)| TempoPoint::step(Beat::new(i as f64 / 256.0), bpm(tempo)));
    let transport = Publisher::new(playing(stopped(TempoMap::new(points).unwrap())));
    Instance::new(short_delay::<F>(&transport))
}

#[test]
fn a_synced_delay_passes_the_checks() {
    let config = RenderConfig::default();
    writes_every_output_sample(moving::<f64>, SHAPE, config);
    non_finite_input_does_not_latch(moving::<f64>, SHAPE, config);
    silent_control_equals_cell(moving::<f64>, SHAPE, config);
    output_does_not_depend_on_the_cut(moving::<f64>, SHAPE, config);
    output_does_not_depend_on_the_cut(moving::<f32>, SHAPE, config);
    f32_agrees_with_f64(moving::<f32>, moving::<f64>, SHAPE, config, 1e-4);
    let offline = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(64)).unwrap(),
        RenderMode::Offline,
    );
    writes_every_output_sample(moving::<f64>, SHAPE, offline);
    process_does_not_allocate(moving::<f64>, SHAPE, config);
}

#[test]
fn a_synced_delay_reports_idle_once_it_has_rung_out() {
    let steady = || {
        let transport = Publisher::new(at(120.0));
        Instance::new(short_delay::<f64>(&transport))
    };
    let mut script = script(4, 64, Source::Noise(0.5), Source::Silence);
    script.extend(crate::support::script(
        600,
        64,
        Source::Silence,
        Source::Silence,
    ));
    script.extend(crate::support::script(
        40,
        64,
        Source::Noise(0.5),
        Source::Silence,
    ));
    let summary = idle_is_honest(steady, SHAPE, RenderConfig::default(), &script);
    assert!(summary.skipped > 100, "{summary:?}");
}

#[test]
fn a_tempo_that_changes_along_the_song_reaches_a_silent_synced_delay() {
    // The tempo changes at beat 1, frame 24000, while nothing sounds and nothing is published.
    let moves = || {
        let transport = Publisher::new(playing(stopped(changing(120.0, 1.0, 150.0))));
        Instance::new(short_delay::<f64>(&transport))
    };
    let mut script = script(4, 64, Source::Noise(0.5), Source::Silence);
    script.extend(crate::support::script(
        380,
        64,
        Source::Silence,
        Source::Silence,
    ));
    script.extend(crate::support::script(
        60,
        64,
        Source::Noise(0.5),
        Source::Silence,
    ));
    let _ = idle_is_honest(moves, SHAPE, RenderConfig::default(), &script);
}

#[test]
fn a_moving_tempo_map_published_to_a_silent_synced_delay_keeps_it_called() {
    // Constant until the node has rung out, then a map that changes tempo later, in the silence.
    let moves = || {
        let transport = Publisher::new(at(120.0));
        let node = short_delay::<f64>(&transport);
        Instance::new(node).with_tweak_at(380 * 64, move || {
            transport.publish(playing(stopped(changing(120.0, 2.0, 150.0))));
        })
    };
    // The change is at frame 48000; the sound comes back after it.
    let mut script = script(4, 64, Source::Noise(0.5), Source::Silence);
    script.extend(crate::support::script(
        760,
        64,
        Source::Silence,
        Source::Silence,
    ));
    script.extend(crate::support::script(
        60,
        64,
        Source::Noise(0.5),
        Source::Silence,
    ));
    let _ = idle_is_honest(moves, SHAPE, RenderConfig::default(), &script);
}

#[test]
fn a_publication_wakes_a_silent_synced_delay() {
    // Blocks of 4 frames too: a call that reaches no point of the grid must not report idle on the
    // tempo of the publication before.
    for block in [64, 4] {
        let make = || {
            let transport = Publisher::new(at(120.0));
            let node = short_delay::<f64>(&transport);
            (Instance::new(node), move || {
                transport.publish(at(150.0));
            })
        };
        let skip = SkipWrite {
            signal: Source::Sine(1.0 / 100.0),
            block,
            // The sound comes back off the grid, so writes land off it too.
            silent: 40_000 / block + 1,
            after: 4_000 / block,
            marked_reference: false,
        };
        write_while_skipped_is_heard(make, SHAPE, RenderConfig::default(), skip, 1e-5);
    }
}
