//! The synced tremolo and auto-pan: the phase of the song position under constructed transports, and
//! the free nodes against the dsp's runners.

use arc_lend::Publisher;
use std::f64::consts::{FRAC_PI_4, TAU};
use tutti_graph_node::testing::prepare_alone;

use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_graph_contract::{
    Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    output_does_not_depend_on_the_cut, process_does_not_allocate, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::song::{Song, stopped_on};
use tutti_nodes_contract::{assert_near, assert_same_bits, channel, played, script};
use tutti_nodes_modulator::tutti_timeline::Transport;
use tutti_nodes_modulator::{AutoPan, LfoWave, Tremolo};
use tutti_units::{BeatDuration, Bipolar, Hz, SampleRate, Samples};

/// The frames of a block of the renders here, off the control grid.
const BLOCK: usize = 500;

/// One signal input and the depth control input.
const SHAPE: Shape = Shape::new(1, 1);

/// The free nodes add a rate control input.
const FREE: Shape = Shape::new(1, 2);

fn beat() -> BeatDuration {
    BeatDuration::new(1.0)
}

fn tremolo<F: Float>(transport: &Publisher<Transport>, wave: LfoWave) -> Tremolo<F> {
    Tremolo::synced(ChannelMap::MONO, wave, transport, beat(), Bipolar::MAX).0
}

fn pan<F: Float>(transport: &Publisher<Transport>) -> AutoPan<F> {
    AutoPan::synced(LfoWave::Sine, transport, beat(), Bipolar::MAX).0
}

/// The output of a steady input of 1 through `instance`, for at least `frames` frames.
fn steady(instance: Instance<f64>, frames: usize) -> Vec<f64> {
    let blocks = frames.div_ceil(BLOCK);
    played(
        instance,
        SHAPE,
        &script(blocks, BLOCK, Source::Constant(1.0), Source::Silence),
    )
}

/// The frames a tremolo or a pan glides for after its wave is put elsewhere.
const GLIDE: u64 = 480;

/// The gain of a tremolo of full depth at `phase` of its wave.
fn gain(phase: f64) -> f64 {
    (1.0 + (TAU * phase).sin()) / 2.0
}

/// The left and right gains of a pan of full depth at `phase` of its wave.
fn sides(phase: f64) -> [f64; 2] {
    let angle = FRAC_PI_4 * (1.0 + (TAU * phase).sin());
    [angle.cos(), angle.sin()]
}

#[test]
fn a_synced_tremolo_has_the_songs_phase_and_phase_zero_on_each_grid_lines_frame() {
    for song in Song::ALL {
        let out = steady(
            Instance::new(tremolo(&Publisher::new(song.transport()), LfoWave::Sine)),
            song.frames(),
        );
        for (n, &y) in out.iter().enumerate().take(song.frames()) {
            let frame = n as u64;
            if song.jumped_within(frame, 1) {
                // The wave glides: it does not step to the new position.
                let step = (y - out[n - 1]).abs();
                assert!(step < 0.01, "{song:?}: a step of {step} at frame {n}");
            }
            if !song.jumped_within(frame, GLIDE) {
                let want = gain(song.phase(frame));
                assert_near(y, want, 1e-8, &format!("{song:?}: frame {n}"));
            }
        }
        for &line in song.line_frames() {
            if !song.jumped_within(line, GLIDE) {
                assert_eq!(out[line as usize], 0.5, "{song:?}: the line at {line}");
            }
        }
    }
}

#[test]
fn a_synced_auto_pan_has_the_songs_phase_and_phase_zero_on_each_grid_lines_frame() {
    for song in Song::ALL {
        let out = steady(
            Instance::new(pan(&Publisher::new(song.transport()))),
            song.frames(),
        );
        let sides_out = [0, 1].map(|c| channel(&out, BLOCK, 2, c));
        for (c, side) in sides_out.iter().enumerate() {
            for (n, &y) in side.iter().enumerate().take(song.frames()) {
                let frame = n as u64;
                let what = format!("{song:?}: channel {c} at frame {n}");
                if song.jumped_within(frame, 1) {
                    let step = (y - side[n - 1]).abs();
                    assert!(step < 0.01, "{what}: a step of {step}");
                }
                if !song.jumped_within(frame, GLIDE) {
                    let want = sides(song.phase(frame))[c];
                    assert_near(y, want, 1e-8, &what);
                }
            }
        }
        let [left, right] = sides(0.0);
        for &line in song.line_frames() {
            if !song.jumped_within(line, GLIDE) {
                assert_eq!(sides_out[0][line as usize], left, "{song:?}: {line}");
                assert_eq!(sides_out[1][line as usize], right, "{song:?}: {line}");
            }
        }
    }
}

#[test]
fn a_publication_takes_a_synced_tremolo_to_the_new_position() {
    let session = Publisher::new(stopped_on(2.25));
    let publisher = session.clone();
    let instance = Instance::new(tremolo(&session, LfoWave::Sine))
        .with_tweak_at(5_000, move || publisher.publish(stopped_on(2.75)));
    let out = steady(instance, 10_000);
    assert_near(out[4_999], gain(0.25), 1e-9, "before");
    // The wave glides from where it was, and is at the new position when the glide has run.
    assert_near(out[5_000], gain(0.25), 5e-3, "published");
    assert_near(out[5_000 + 240], 0.5, 1e-2, "half way");
    assert_near(out[5_000 + GLIDE as usize], gain(0.75), 1e-9, "after");
}

/// A synced square wave is the dsp's at the song's rate and place: the jumps are band-limited over
/// the width that rate gives.
#[test]
fn a_synced_square_tremolo_is_the_dsps_at_the_songs_rate_and_place() {
    let song = Song::Lines;
    let square = LfoWave::Square;
    let out = steady(
        Instance::new(tremolo(&Publisher::new(song.transport()), square)),
        48_000,
    );
    let controls = dsp::TremoloControls {
        rate: Hz::new(130.0 / 60.0),
        depth: Bipolar::MAX,
    };
    let mut dsp = dsp::Tremolo::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        square,
        &controls,
        Samples::new(16),
    );
    let zero = [0.0_f64];
    let want: Vec<f64> = (0..48_000u64)
        .map(|n| {
            let mut y = [0.0_f64];
            let still = Modulation {
                law: Offset::Linear,
                frames: &zero,
            };
            let signals = dsp::TremoloSignals {
                rate: still,
                depth: still,
            };
            dsp.follow((n * 13 / 288_000) as f64 + song.phase(n));
            let mut block = Block::new(Planes::mono(&[1.0]), PlanesMut::mono(&mut y)).unwrap();
            dsp.process(signals, &mut block).unwrap();
            y[0]
        })
        .collect();
    assert!(want.iter().any(|&y| y > 0.01 && y < 0.99), "no jump edge");
    for (n, (&got, &want)) in out.iter().zip(&want).enumerate() {
        assert_near(got, want, 1e-8, &format!("frame {n}"));
    }
}

fn synced_tremolo<F: Float>() -> Instance<F> {
    let session = Publisher::new(Song::Lines.transport());
    let (node, controls) = Tremolo::<F>::synced(
        ChannelMap::MONO,
        LfoWave::Sine,
        &session,
        BeatDuration::new(1.0 / 64.0),
        Bipolar::MAX,
    );
    Instance::new(node).with_tweak(move |block| {
        controls
            .division
            .store(BeatDuration::new((1 + block % 3) as f64 / 64.0));
    })
}

fn synced_pan<F: Float>() -> Instance<F> {
    let session = Publisher::new(Song::Lines.transport());
    Instance::new(
        AutoPan::synced(
            LfoWave::Sine,
            &session,
            BeatDuration::new(1.0 / 64.0),
            Bipolar::MAX,
        )
        .0,
    )
}

fn checks<F: Float>(make: fn() -> Instance<F>) {
    let config = RenderConfig::default();
    writes_every_output_sample(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn a_synced_tremolo_and_auto_pan_pass_the_checks() {
    let config = RenderConfig::default();
    checks(synced_tremolo::<f64>);
    checks(synced_tremolo::<f32>);
    checks(synced_pan::<f64>);
    checks(synced_pan::<f32>);
    f32_agrees_with_f64(
        synced_tremolo::<f32>,
        synced_tremolo::<f64>,
        SHAPE,
        config,
        None,
        1e-6,
    )
    .unwrap();
    f32_agrees_with_f64(
        synced_pan::<f32>,
        synced_pan::<f64>,
        SHAPE,
        config,
        None,
        1e-6,
    )
    .unwrap();
    let (declaration, _) = prepare_alone(
        &mut tremolo::<f64>(&Publisher::new(stopped_on(0.0)), LfoWave::Sine),
        &config,
    )
    .unwrap();
    assert_eq!(declaration.audio_inputs().len(), 2);
}

#[test]
fn a_synced_tremolo_and_auto_pan_are_skipped_on_silence_and_give_the_same_bits() {
    // Blocks off the control grid. A length is written while the node is skipped, at a block
    // between two grid points, and sound comes back after.
    let mut steps = sound_between_silences(50, 40);
    steps.extend(script(8, 50, Source::Noise(0.5), Source::Silence));
    let written = steps.len() as u64 * 50 - 8 * 50 - 21 * 50;
    let tremolo = || {
        let session = Publisher::new(Song::Lines.transport());
        let (node, controls) = Tremolo::<f64>::synced(
            ChannelMap::MONO,
            LfoWave::Sine,
            &session,
            BeatDuration::new(1.0 / 64.0),
            Bipolar::MAX,
        );
        Instance::new(node).with_tweak_at(written, move || {
            controls.division.store(BeatDuration::new(3.0 / 64.0));
        })
    };
    let pan = || {
        let session = Publisher::new(Song::Lines.transport());
        let (node, controls) = AutoPan::<f64>::synced(
            LfoWave::Sine,
            &session,
            BeatDuration::new(1.0 / 64.0),
            Bipolar::MAX,
        );
        Instance::new(node).with_tweak_at(written, move || {
            controls.division.store(BeatDuration::new(3.0 / 64.0));
        })
    };
    let config = RenderConfig::default();
    for summary in [
        idle_is_honest(tremolo, SHAPE, config, &steps).unwrap(),
        idle_is_honest(pan, SHAPE, config, &steps).unwrap(),
    ] {
        assert!(summary.skipped > 20, "{summary:?}");
    }
}

/// Under a loop the song leaves the wave's own course while the node would be skipped, so it is
/// called.
#[test]
fn a_synced_tremolo_and_auto_pan_under_a_loop_are_not_skipped_while_it_plays() {
    let looped = || Publisher::new(Song::Loop.transport());
    let steps = sound_between_silences(50, 100);
    let config = RenderConfig::default();
    let tremolo = idle_is_honest(
        || Instance::new(tremolo::<f64>(&looped(), LfoWave::Sine)),
        SHAPE,
        config,
        &steps,
    )
    .unwrap();
    let pan = idle_is_honest(
        || Instance::new(pan::<f64>(&looped())),
        SHAPE,
        config,
        &steps,
    )
    .unwrap();
    assert_eq!((tremolo.skipped, pan.skipped), (0, 0));
}

#[test]
fn a_free_tremolo_and_a_free_auto_pan_are_the_dsps_to_the_bit() {
    let frames = 4_000;
    let noise = |c: usize| -> Vec<f64> {
        (0..frames as u64)
            .map(|n| Source::Noise(0.5).sample_at(0, c, n))
            .collect()
    };
    let steps = script(8, BLOCK, Source::Noise(0.5), Source::Silence);
    let still = || Modulation::<f64> {
        law: Offset::Linear,
        frames: &[0.0; 4_000],
    };

    let (node, _) = Tremolo::<f64>::new(
        ChannelMap::MONO,
        LfoWave::Triangle,
        Hz::new(30.0),
        Bipolar::MAX,
    );
    let got = played(Instance::new(node), FREE, &steps);
    let input = noise(0);
    let mut want = vec![0.0; frames];
    let mut runner = dsp::Tremolo::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        LfoWave::Triangle,
        &dsp::TremoloControls {
            rate: Hz::new(30.0),
            depth: Bipolar::MAX,
        },
        Samples::new(16),
    );
    let signals = dsp::TremoloSignals {
        rate: still(),
        depth: still(),
    };
    let mut block = Block::new(Planes::mono(&input), PlanesMut::mono(&mut want)).unwrap();
    runner.process(signals, &mut block).unwrap();
    assert_same_bits(&got, &want, "the tremolo");

    let (node, _) = AutoPan::<f64>::new(LfoWave::Sine, Hz::new(30.0), Bipolar::MAX);
    let got = played(Instance::new(node), FREE, &steps);
    let input = [noise(0), noise(1)].concat();
    let mut want = vec![0.0; 2 * frames];
    let mut runner = dsp::AutoPan::new(
        SampleRate::HZ_48000,
        LfoWave::Sine,
        &dsp::AutoPanControls {
            rate: Hz::new(30.0),
            depth: Bipolar::MAX,
        },
        Samples::new(16),
    );
    let signals = dsp::AutoPanSignals {
        rate: still(),
        depth: still(),
    };
    let mut block = Block::new(
        Planes::new(&input, ChannelCount::STEREO).unwrap(),
        PlanesMut::new(&mut want, ChannelCount::STEREO).unwrap(),
    )
    .unwrap();
    runner.process(signals, &mut block).unwrap();
    for c in 0..2 {
        let got = channel(&got, BLOCK, 2, c);
        assert_same_bits(&got, &want[c * frames..][..frames], "the auto-pan");
    }
}
