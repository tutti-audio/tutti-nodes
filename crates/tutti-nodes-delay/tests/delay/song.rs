//! The synced swept delay and phaser: the phase of the song position under constructed transports,
//! and the free nodes' checks on the synced ones.

use arc_lend::Publisher;
use core::num::NonZeroUsize;
use std::f64::consts::TAU;

use crate::support::{assert_near, channel, played, script, seconds};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_time_varying_delay as dsp;
use tutti_dsp_time_varying_delay::{Sweep, SweepRange};
use tutti_graph_contract::{
    Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    output_does_not_depend_on_the_cut, process_does_not_allocate, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig};
use tutti_nodes_contract::song::{Song, stopped_on};
use tutti_nodes_delay::tutti_timeline::{Playback, Transport};
use tutti_nodes_delay::{Phaser, SweptDelay, SyncedSweep, Vibrato};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_units::{
    Beat, BeatDuration, Bpm, Cents, Feedback, Frame, Hz, Phase, SampleRate, Samples, Seconds,
};

/// The frames of a block of the renders here, off the control grid.
const BLOCK: usize = 500;

/// One signal input and the centre, depth and feedback control inputs.
const SWEPT: Shape = Shape::new(1, 3);

/// One signal input and the depth and feedback control inputs.
const PHASER: Shape = Shape::new(1, 2);

/// The frames a sweep is given to glide in after its wave is put elsewhere: the longest glide here
/// is the phaser's, of 2400 frames.
const GLIDE: u64 = 3_000;

/// A line of 20 frames swept by 8, with no feedback.
fn sweep() -> SyncedSweep {
    SyncedSweep {
        centre: seconds(20.0),
        depth: seconds(8.0),
        feedback: Feedback::new(0.0).unwrap(),
    }
}

fn swept<F: Float>(
    transport: &Publisher<Transport>,
    map: ChannelMap,
    spread: f64,
    division: f64,
) -> (SweptDelay<F>, tutti_nodes_delay::SyncedSweptDelayControls) {
    SweptDelay::synced(
        map,
        DelayTime::new(Seconds::new(0.01)).unwrap(),
        sweep(),
        Phase::new(spread).unwrap(),
        transport,
        BeatDuration::new(division),
    )
}

fn phaser<F: Float>(
    transport: &Publisher<Transport>,
    map: ChannelMap,
    division: f64,
) -> (Phaser<F>, tutti_nodes_delay::SyncedPhaserControls) {
    Phaser::synced(
        map,
        NonZeroUsize::new(4).unwrap(),
        SweepRange::DEFAULT,
        transport,
        BeatDuration::new(division),
    )
}

/// The frames of delay at each frame of the first `frames` frames of the output of `node`, read off
/// a ramp: what comes out at a frame says which frame it went in at, and a cubic read of a ramp is
/// exact. `before` runs before the block of each frame it is given.
fn delays(node: SweptDelay<f64>, frames: usize, before: impl FnMut(usize)) -> Vec<f64> {
    delays_driven(node, frames, &[], before)
}

/// As [`delays`], with the control inputs of `driven` carrying the constant beside them.
fn delays_driven(
    mut node: impl Node<f64>,
    frames: usize,
    driven: &[(usize, f64)],
    mut before: impl FnMut(usize),
) -> Vec<f64> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let inputs: Vec<_> = rig
        .declaration()
        .audio_inputs()
        .iter()
        .map(|(i, _)| i)
        .collect();
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let mut delays = Vec::new();
    for start in (0..frames).step_by(BLOCK) {
        before(start);
        let mut input = rig.audio_input_mut(inputs[0]);
        for (i, x) in input.plane_mut(0)[..BLOCK].iter_mut().enumerate() {
            *x = (start + i) as f64;
        }
        for (at, &control) in inputs.iter().enumerate().skip(1) {
            match driven.iter().find(|(driven, _)| *driven == at) {
                Some(&(_, value)) => {
                    rig.audio_input_mut(control).plane_mut(0)[..BLOCK].fill(value);
                }
                None => rig.silence_audio_input(control),
            }
        }
        rig.run(
            Samples::new(BLOCK),
            OutputFrame::new(
                Frame::new(start as u64),
                Alignment::new(Samples::ZERO),
                Arrival::new(Samples::ZERO),
            ),
        )
        .unwrap();
        let output = rig.audio_output(out);
        for (i, &y) in output.plane(0)[..BLOCK].iter().enumerate() {
            delays.push((start + i) as f64 - y);
        }
    }
    delays
}

#[test]
fn a_synced_swept_delay_reads_at_the_songs_phase_and_at_the_centre_on_each_grid_lines_frame() {
    for song in Song::ALL {
        let session = Publisher::new(song.transport());
        let (node, _) = swept::<f64>(&session, ChannelMap::MONO, 0.0, 1.0);
        let got = delays(node, song.frames(), |_| {});
        for (n, &delay) in got.iter().enumerate().take(song.frames()).skip(64) {
            let frame = n as u64;
            if song.jumped_within(frame, 1) {
                // The wave glides: the read does not step to the new position.
                let step = (delay - got[n - 1]).abs();
                assert!(step < 0.2, "{song:?}: a step of {step} at frame {n}");
            }
            if !song.jumped_within(frame, GLIDE) {
                let want = 20.0 + 8.0 * (TAU * song.phase(frame)).sin();
                assert_near(delay, want, 1e-6, &format!("{song:?}: frame {n}"));
            }
        }
        for &line in song.line_frames() {
            if line >= 64 && !song.jumped_within(line, GLIDE) {
                let got = got[line as usize];
                assert_near(got, 20.0, 1e-9, &format!("{song:?}: the line at {line}"));
            }
        }
    }
}

#[test]
fn a_synced_swept_delay_takes_a_publication_and_a_length_written() {
    let session = Publisher::new(stopped_on(2.25));
    let (node, controls) = swept::<f64>(&session, ChannelMap::MONO, 0.0, 1.0);
    let got = delays(node, 6_000, |start| match start {
        2_000 => session.publish(stopped_on(2.75)),
        4_000 => controls.division.store(BeatDuration::new(2.0)),
        _ => {}
    });
    // A quarter cycle, three quarters, and 0.375 of a cycle of two beats, each reached by a glide.
    assert_near(got[1_999], 28.0, 1e-6, "before");
    assert_near(got[2_000], 28.0, 0.05, "published");
    assert_near(got[3_999], 12.0, 1e-6, "glided");
    let want = 20.0 + 8.0 * (TAU * 0.375).sin();
    assert_near(got[5_999], want, 1e-6, "written");
}

#[test]
fn a_synced_phaser_is_the_dsps_with_each_channel_at_the_songs_place() {
    for song in [Song::Lines, Song::Loop, Song::Meter, Song::Stopped] {
        let frames: usize = 48_000.min(song.frames()).div_ceil(BLOCK) * BLOCK;
        let session = Publisher::new(song.transport());
        let (node, _) = phaser::<f64>(&session, ChannelMap::STEREO, 1.0);
        let got = played(
            Instance::new(node),
            PHASER,
            &script(frames / BLOCK, BLOCK, Source::Noise(0.5), Source::Silence),
        );
        let mut dsp = dsp::Phaser::<f64>::new(
            &dsp::PhaserLayout::new(
                ChannelCount::STEREO,
                SampleRate::HZ_48000,
                NonZeroUsize::new(4).unwrap(),
                SweepRange::DEFAULT,
                Samples::new(16),
            )
            .unwrap(),
            &dsp::PhaserControls::DEFAULT,
        );
        // The rate of a cycle of one beat: the beats a second, and none while stopped. A jump
        // glides from where the frame before left the wave, run on at it.
        let speed = match song {
            Song::Lines => 130.0 / 60.0,
            Song::Loop | Song::Meter => 2.0,
            Song::Stopped => 0.0,
        };
        dsp.retarget(&dsp::PhaserControls {
            rate: Hz::new(speed),
            ..dsp::PhaserControls::DEFAULT
        });
        dsp.locate(song.phase(0));
        dsp.jump_to_target();
        let input: Vec<f64> = (0..2)
            .flat_map(|c| (0..frames as u64).map(move |n| Source::Noise(0.5).sample_at(0, c, n)))
            .collect();
        let mut want = vec![0.0; 2 * frames];
        {
            let mut block = Block::new(
                Planes::new(&input, ChannelCount::STEREO).unwrap(),
                PlanesMut::new(&mut want, ChannelCount::STEREO).unwrap(),
            )
            .unwrap();
            for n in 0..frames {
                // The whole cycles only tell one cycle from the next, which a sine does not.
                if song.jumped_within(n as u64, 1) {
                    dsp.locate(song.phase(n as u64));
                } else {
                    dsp.follow(song.phase(n as u64));
                }
                dsp.process(&mut block.slice_mut(n..n + 1)).unwrap();
            }
        }
        for c in 0..2 {
            let got = channel(&got, BLOCK, 2, c);
            for (n, (&y, &want)) in got.iter().zip(&want[c * frames..]).enumerate() {
                assert_near(
                    y,
                    want,
                    1e-6,
                    &format!("{song:?}: channel {c} at frame {n}"),
                );
            }
        }
    }
}

/// The rate of a synced node is its length at the tempo: `bpm / (60 * division)` hertz, here 4 Hz
/// (half a beat at 120 BPM) and 8 Hz (a quarter of one).
#[test]
fn a_synced_sweep_goes_one_cycle_a_division_at_the_tempo() {
    for (division, rate) in [(0.5, 4.0), (0.25, 8.0)] {
        let session = Publisher::new(Song::Meter.transport());
        let (node, _) = swept::<f64>(&session, ChannelMap::MONO, 0.0, division);
        let got = delays(node, 24_000, |_| {});
        for (n, &delay) in got.iter().enumerate().skip(64) {
            let want = 20.0 + 8.0 * (TAU * rate * n as f64 / 48_000.0).sin();
            assert_near(delay, want, 1e-6, &format!("{division} beats at frame {n}"));
        }

        // The phaser of that length is the free phaser at that rate.
        let session = Publisher::new(Song::Meter.transport());
        let steps = script(48, BLOCK, Source::Noise(0.5), Source::Silence);
        let synced = phaser::<f64>(&session, ChannelMap::MONO, division).0;
        let got = played(Instance::new(synced), PHASER, &steps);
        let (free, controls) = Phaser::<f64>::new(
            ChannelMap::MONO,
            NonZeroUsize::new(4).unwrap(),
            SweepRange::DEFAULT,
        );
        controls.rate.store(Hz::new(rate));
        let free_shape = Shape::new(1, 3);
        let want = played(Instance::new(free), free_shape, &steps);
        let got = channel(&got, BLOCK, 1, 0);
        for (n, (&y, &want)) in got.iter().zip(&channel(&want, BLOCK, 1, 0)).enumerate() {
            assert_near(
                y,
                want,
                1e-6,
                &format!("{division} beats: phaser at frame {n}"),
            );
        }
    }
}

/// The chorus and the flanger synced start at the numbers of the free ones.
#[test]
fn the_synced_chorus_and_flanger_sweeps_are_the_free_ones_without_their_rate() {
    for (synced, free) in [
        (SyncedSweep::CHORUS, Sweep::CHORUS),
        (SyncedSweep::FLANGER, Sweep::FLANGER),
    ] {
        let want = SyncedSweep {
            centre: free.centre,
            depth: free.depth,
            feedback: free.feedback,
        };
        assert_eq!(synced, want);
    }
}

fn moving_swept<F: Float>() -> Instance<F> {
    let session = Publisher::new(Song::Lines.transport());
    let (node, controls) = swept::<F>(&session, ChannelMap::MONO, 0.25, 1.0 / 64.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .division
            .store(BeatDuration::new((1 + block % 3) as f64 / 64.0));
    })
}

fn moving_phaser<F: Float>() -> Instance<F> {
    let session = Publisher::new(Song::Lines.transport());
    Instance::new(phaser::<F>(&session, ChannelMap::MONO, 1.0 / 64.0).0)
}

fn checks<F: Float>(make: fn() -> Instance<F>, shape: Shape) {
    let config = RenderConfig::default();
    writes_every_output_sample(make, shape, config).unwrap();
    output_does_not_depend_on_the_cut(make, shape, config).unwrap();
    process_does_not_allocate(make, shape, config).unwrap();
}

#[test]
fn a_synced_swept_delay_and_phaser_pass_the_checks() {
    let config = RenderConfig::default();
    checks(moving_swept::<f64>, SWEPT);
    checks(moving_swept::<f32>, SWEPT);
    checks(moving_phaser::<f64>, PHASER);
    checks(moving_phaser::<f32>, PHASER);
    f32_agrees_with_f64(
        moving_swept::<f32>,
        moving_swept::<f64>,
        SWEPT,
        config,
        None,
        1e-4,
    )
    .unwrap();
    f32_agrees_with_f64(
        moving_phaser::<f32>,
        moving_phaser::<f64>,
        PHASER,
        config,
        None,
        1e-4,
    )
    .unwrap();
}

#[test]
fn a_synced_swept_delay_and_phaser_are_skipped_at_rest_and_give_the_same_bits() {
    // Blocks off the control grid. A length is written while the node is skipped, at a block
    // between two grid points, and sound comes back after.
    let mut steps = sound_between_silences(50, 600);
    steps.extend(script(8, 50, Source::Noise(0.5), Source::Silence));
    let written = steps.len() as u64 * 50 - 8 * 50 - 300 * 50;
    let written_swept = || {
        let session = Publisher::new(Song::Lines.transport());
        let (node, controls) = swept::<f64>(&session, ChannelMap::MONO, 0.25, 1.0 / 64.0);
        Instance::new(node).with_tweak_at(written, move || {
            controls.division.store(BeatDuration::new(3.0 / 64.0));
        })
    };
    let written_phaser = || {
        let session = Publisher::new(Song::Lines.transport());
        let (node, controls) = phaser::<f64>(&session, ChannelMap::MONO, 1.0 / 64.0);
        // No feedback, so that the chains come to rest inside the silence.
        controls.feedback.store(Feedback::new(0.0).unwrap());
        Instance::new(node).with_tweak_at(written, move || {
            controls.division.store(BeatDuration::new(3.0 / 64.0));
        })
    };
    let config = RenderConfig::default();
    for (name, summary) in [
        (
            "swept",
            idle_is_honest(written_swept, SWEPT, config, &steps).unwrap(),
        ),
        (
            "phaser",
            idle_is_honest(written_phaser, PHASER, config, &steps).unwrap(),
        ),
    ] {
        assert!(summary.skipped > 100, "{name}: {summary:?}");
    }
}

/// Under a loop the song leaves the sweep's own course while the node would be skipped, so it is
/// called.
#[test]
fn a_synced_swept_delay_and_phaser_under_a_loop_are_not_skipped_while_it_plays() {
    let swept = || {
        let session = Publisher::new(Song::Loop.transport());
        Instance::new(swept::<f64>(&session, ChannelMap::MONO, 0.0, 1.0 / 64.0).0)
    };
    let phaser = || {
        let session = Publisher::new(Song::Loop.transport());
        let (node, controls) = phaser::<f64>(&session, ChannelMap::MONO, 1.0 / 64.0);
        controls.feedback.store(Feedback::new(0.0).unwrap());
        Instance::new(node)
    };
    let steps = sound_between_silences(50, 100);
    let config = RenderConfig::default();
    for summary in [
        idle_is_honest(swept, SWEPT, config, &steps).unwrap(),
        idle_is_honest(phaser, PHASER, config, &steps).unwrap(),
    ] {
        assert_eq!(summary.skipped, 0, "{summary:?}");
    }
}

/// One signal input and the centre and swing control inputs.
const VIBRATO: Shape = Shape::new(1, 2);

/// The frames of the centre of the synced vibratos whose delays are read.
const CENTRE: f64 = 480.0;

fn vibrato<F: Float>(
    transport: &Publisher<Transport>,
    division: f64,
) -> (Vibrato<F>, tutti_nodes_delay::SyncedVibratoControls) {
    Vibrato::synced(
        ChannelMap::MONO,
        seconds(CENTRE),
        Cents::new(50.0),
        transport,
        BeatDuration::new(division),
    )
}

/// The frames of depth that give a swing of `cents` at `rate` hertz: `(2^(cents / 1200) - 1) /
/// (2 pi rate)` seconds.
fn depth(cents: f64, rate: f64) -> f64 {
    (2f64.powf(cents / 1200.0) - 1.0) / (TAU * rate) * 48_000.0
}

#[test]
fn a_synced_vibrato_reads_at_the_songs_phase_with_the_depth_of_its_swing_at_the_tempo() {
    for song in Song::ALL {
        // A cycle of one beat: the rate is the beats a second, stopped or not.
        let rate = if song == Song::Lines { 130.0 } else { 120.0 } / 60.0;
        let session = Publisher::new(song.transport());
        let (node, _) = vibrato::<f64>(&session, 1.0);
        let got = delays_driven(node, song.frames(), &[], |_| {});
        for (n, &delay) in got.iter().enumerate().take(song.frames()).skip(1_000) {
            let frame = n as u64;
            if !song.jumped_within(frame, GLIDE) {
                let want = CENTRE + depth(50.0, rate) * (TAU * song.phase(frame)).sin();
                assert_near(delay, want, 1e-6, &format!("{song:?}: frame {n}"));
            }
        }
    }
}

#[test]
fn a_synced_vibrato_takes_a_new_tempo_and_a_length_written() {
    let stopped = |tempo: f64| {
        Transport::new(
            TempoMap::constant(Bpm::new(tempo).unwrap()),
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(4096),
        )
        .with_playback(Playback::Stopped {
            beat: Beat::new(2.25),
        })
        .unwrap()
    };
    let session = Publisher::new(stopped(120.0));
    let (node, controls) = vibrato::<f64>(&session, 1.0);
    let got = delays_driven(node, 12_000, &[], |start| match start {
        2_000 => session.publish(stopped(60.0)),
        6_000 => controls.division.store(BeatDuration::new(2.0)),
        _ => {}
    });
    // A quarter of a cycle of a beat at 2 Hz, then at 1 Hz, which doubles the depth; then the
    // ninth eighth of a cycle of two beats at 0.5 Hz, four times the first depth.
    assert_near(got[1_999], CENTRE + depth(50.0, 2.0), 1e-6, "before");
    assert_near(got[5_999], CENTRE + depth(50.0, 1.0), 1e-6, "published");
    // The depth moves at an eighth of a frame a frame, not at once.
    assert!(
        got[2_100] < CENTRE + depth(50.0, 2.0) + 20.0,
        "{}",
        got[2_100]
    );
    let want = CENTRE + depth(50.0, 0.5) * (TAU * 0.125).sin();
    assert_near(got[11_999], want, 1e-6, "written");
}

#[test]
fn a_synced_vibratos_swing_input_moves_the_depth() {
    let session = Publisher::new(Song::Lines.transport());
    let (node, _) = vibrato::<f64>(&session, 1.0);
    // Input 2 is the swing: 50 cents more on the cell's 50.
    let got = delays_driven(node, 24_000, &[(2, 50.0)], |_| {});
    for (n, &delay) in got.iter().enumerate().skip(1_000) {
        let phase = Song::Lines.phase(n as u64);
        let want = CENTRE + depth(100.0, 130.0 / 60.0) * (TAU * phase).sin();
        assert_near(delay, want, 1e-6, &format!("frame {n}"));
    }
}

fn moving_vibrato<F: Float>() -> Instance<F> {
    let session = Publisher::new(Song::Lines.transport());
    let (node, controls) = vibrato::<F>(&session, 1.0 / 64.0);
    Instance::new(node).with_tweak(move |block| {
        controls
            .division
            .store(BeatDuration::new((1 + block % 3) as f64 / 64.0));
    })
}

#[test]
fn a_synced_vibrato_passes_the_checks() {
    checks(moving_vibrato::<f64>, VIBRATO);
    checks(moving_vibrato::<f32>, VIBRATO);
    f32_agrees_with_f64(
        moving_vibrato::<f32>,
        moving_vibrato::<f64>,
        VIBRATO,
        RenderConfig::default(),
        None,
        1e-4,
    )
    .unwrap();
}

/// A slower tempo published while the node is skipped is taken from the publication on, though
/// no cell was written.
#[test]
fn a_synced_vibrato_is_skipped_at_rest_and_woken_by_a_publication() {
    // Sound comes back for longer than the centre's delay, so that the depth of the frames it is
    // read at is heard.
    let mut steps = sound_between_silences(50, 600);
    steps.extend(script(40, 50, Source::Noise(0.5), Source::Silence));
    let written = steps.len() as u64 * 50 - 40 * 50 - 300 * 50;
    let published = || {
        let session = Publisher::new(Song::Lines.transport());
        // A cycle of a beat, whose depth is over a hundred frames and doubles at half the tempo.
        let node = vibrato::<f64>(&session, 1.0).0;
        Instance::new(node).with_tweak_at(written, move || {
            let slower = Transport::new(
                TempoMap::constant(Bpm::new(65.0).unwrap()),
                Default::default(),
                SampleRate::HZ_48000,
                Samples::new(4096),
            )
            .with_playback(Playback::Stopped {
                // A quarter of a cycle, where the depth is all of the sweep.
                beat: Beat::new(2.25),
            })
            .unwrap();
            session.publish(slower);
        })
    };
    let summary = idle_is_honest(published, VIBRATO, RenderConfig::default(), &steps).unwrap();
    assert!(summary.skipped > 100, "{summary:?}");
}

/// Under a tempo map that changes, the depth moves with no write and no publication, so the node
/// is called all along.
#[test]
fn a_synced_vibrato_under_a_changing_tempo_is_not_skipped_while_it_plays() {
    let changing = || {
        let map = TempoMap::new([
            TempoPoint::step(Beat::ZERO, Bpm::new(240.0).unwrap()),
            TempoPoint::step(Beat::new(1.0), Bpm::new(60.0).unwrap()),
        ])
        .unwrap();
        Transport::new(
            map,
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(4096),
        )
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .unwrap()
    };
    let steps = sound_between_silences(50, 600);
    let make = || {
        let session = Publisher::new(changing());
        Instance::new(vibrato::<f64>(&session, 1.0 / 8.0).0)
    };
    let summary = idle_is_honest(make, VIBRATO, RenderConfig::default(), &steps).unwrap();
    assert_eq!(summary.skipped, 0, "{summary:?}");
}
