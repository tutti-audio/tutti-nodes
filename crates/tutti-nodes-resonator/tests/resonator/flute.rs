//! The flute: the pitch and the register it sounds, its stream against the dsp's, its control
//! inputs and its silence once the breath stops.

use crate::support::{RATE, blocks, cents, driven, partial, ring};
use crate::tail::assert_cut_under_floor;
use tutti_dsp_waveguide as dsp;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, assert_same_bits, render_honouring_idle,
};
use tutti_nodes_idle::Idle;
use tutti_nodes_resonator::{Flute, FluteControls, JetRatio, LowestPitch, ReflectionPole};
use tutti_units::{Hz, Normalized, SampleRate, Tail};

/// The signal is the mouth pressure; then the frequency, jet, reflection and noise inputs.
const CONTROLS: usize = 4;

fn flute(hz: f64) -> (Flute<f64>, FluteControls) {
    Flute::new(Hz::new(hz))
}

fn unit(x: f64) -> Normalized {
    Normalized::new(x).unwrap()
}

/// A second of a steady breath of 0.7, the last 16 384 frames.
fn steady(instance: Instance<f64>, script: Vec<Step>) -> Vec<f64> {
    ring(instance, CONTROLS, &script)[31_616..].to_vec()
}

fn breath() -> Vec<Step> {
    blocks(48_000, Source::Constant(0.7))
}

#[test]
fn a_blown_flute_sounds_its_pitch_to_two_cents() {
    // The dsp's bound at a pressure from 0.5 to 1: 55 Hz to 4186 Hz.
    for hz in [55.0, 147.0, 440.0, 1_760.0, 4_186.0] {
        let (node, _) = flute(hz);
        let out = steady(Instance::new(node), breath());
        let (got, level) = partial(&out, hz);
        assert!(level > 1e-3, "{hz} Hz: level {level}");
        assert!(cents(got, hz).abs() < 2.0, "{hz} Hz: sounds {got} Hz");
    }
}

#[test]
fn a_jet_of_half_the_ratio_overblows_the_flute_to_the_octave() {
    for hz in [220.0, 440.0] {
        let played = |jet: f64| {
            let (node, controls) = flute(hz);
            controls.jet.store(JetRatio::new(jet).unwrap());
            steady(Instance::new(node), breath())
        };
        let low = played(0.5);
        assert!(
            partial(&low, hz).1 > 10.0 * partial(&low, 2.0 * hz).1,
            "{hz}"
        );
        let high = played(0.25);
        let (got, level) = partial(&high, 2.0 * hz);
        assert!(level > 1e-3, "{hz} Hz: level {level}");
        assert!(cents(got, 2.0 * hz).abs() < 2.0, "{hz} Hz: sounds {got} Hz");
        assert!(partial(&high, hz).1 < 0.01 * level, "{hz} Hz");
    }
}

#[test]
fn the_flute_is_the_dsps_flute_at_its_controls() {
    let (node, controls) = flute(330.0);
    controls.jet.store(JetRatio::new(0.45).unwrap());
    controls
        .reflection
        .store(ReflectionPole::new(-0.7).unwrap());
    controls.noise.store(unit(0.2));
    let script = blocks(8_192, Source::Noise(0.8));
    let out = ring(Instance::new(node), CONTROLS, &script);
    let mut dsp = dsp::Flute::<f64>::new(LowestPitch::DEFAULT, SampleRate::HZ_48000);
    dsp.retarget(&dsp::FluteControls {
        frequency: Hz::new(330.0),
        jet: dsp::JetRatio::new(0.45).unwrap(),
        reflection: dsp::ReflectionPole::new(-0.7).unwrap(),
        noise: unit(0.2),
    });
    let mut want: Vec<f64> = (0..8_192)
        .map(|n| Source::Noise(0.8).sample_at(0, 0, n))
        .collect();
    dsp.process(&mut want);
    assert!(want.iter().any(|&y| y != 0.0), "no sound");
    assert_same_bits(&out, &want, "the dsp's flute");
}

#[test]
fn each_control_input_of_a_flute_adds_to_its_cell() {
    let played = |values: [f64; 4], input: Option<(usize, f64)>| {
        let [hz, jet, reflection, noise] = values;
        let (node, controls) = flute(hz);
        controls.jet.store(JetRatio::new(jet).unwrap());
        controls
            .reflection
            .store(ReflectionPole::new(reflection).unwrap());
        controls.noise.store(unit(noise));
        let mut script = blocks(4_096, Source::Constant(0.7));
        if let Some((index, offset)) = input {
            script = driven(script, index, Source::Constant(offset));
        }
        ring(Instance::new(node), CONTROLS, &script)
    };
    let base = [440.0, 0.5, -0.5, 0.125];
    let plain = played(base, None);
    // An octave on the frequency's input; the others are added.
    for (index, offset, moved) in [
        (0, 1.0, [880.0, 0.5, -0.5, 0.125]),
        (1, 0.25, [440.0, 0.75, -0.5, 0.125]),
        (2, 0.25, [440.0, 0.5, -0.25, 0.125]),
        (3, 0.25, [440.0, 0.5, -0.5, 0.375]),
    ] {
        let cell = played(moved, None);
        assert!(cell != plain, "control {index}: the write is not heard");
        let input = played(base, Some((index, offset)));
        assert_same_bits(&input, &cell, &format!("control input {index}"));
    }
}

#[test]
fn a_flute_is_silent_and_skipped_once_the_breath_stops() {
    let hz = 2_000.0;
    let blown = 4_800;
    // The dsp's tail for the bore after that breath.
    let mut dsp = dsp::Flute::<f64>::new(LowestPitch::DEFAULT, SampleRate::HZ_48000);
    dsp.retarget(&dsp::FluteControls {
        frequency: Hz::new(hz),
        ..dsp::FluteControls::DEFAULT
    });
    dsp.process(&mut vec![0.7; blown]);
    dsp.tick(0.0);
    let Tail::Finite(tail) = dsp.tail(Idle::FLOOR) else {
        panic!("a finite tail")
    };
    let tail = tail.get();
    let silent = 2 * tail + 4_096;
    let mut script = blocks(blown, Source::Constant(0.7));
    script.extend(blocks(silent, Source::Silence));
    let (node, _) = flute(hz);
    let shape = Shape {
        signals: 1,
        controls: CONTROLS,
    };
    let report =
        render_honouring_idle(Instance::new(node), shape, RenderConfig::default(), &script);
    let out: Vec<f64> = report.blocks.into_iter().flatten().collect();
    assert!(out[..blown].iter().any(|y| y.abs() > 0.05), "no tone");
    // The floor is a ratio of the largest pressure, 0.7.
    let floor = 0.7 * Idle::FLOOR.to_amplitude().get();
    for (n, y) in out.iter().enumerate().skip(blown + tail) {
        assert!(y.abs() <= floor, "frame {n}: {y}");
    }
    assert!(report.skipped > 0, "never skipped within {silent} frames");
    assert!(out[out.len() - 64..].iter().all(|&y| y == 0.0));
    // A tail far past the ring is still a second at most here.
    assert!((tail as f64) < RATE, "{tail}");
}

#[test]
fn a_flute_rings_as_the_dsps_until_what_it_stores_is_under_the_floor() {
    let hz = 2_000.0;
    let (blown, moved_at) = (4_800, 4_800 + 640);
    let controls = |reflection: f64| dsp::FluteControls {
        frequency: Hz::new(hz),
        reflection: dsp::ReflectionPole::new(reflection).unwrap(),
        ..dsp::FluteControls::DEFAULT
    };
    for moved in [None, Some(-0.9)] {
        let mut dsp = dsp::Flute::<f64>::new(LowestPitch::DEFAULT, SampleRate::HZ_48000);
        dsp.retarget(&controls(-0.5));
        dsp.process(&mut vec![0.7; blown]);
        let mut ring_out = vec![0.0; moved_at - blown];
        dsp.process(&mut ring_out);
        if let Some(reflection) = moved {
            dsp.retarget(&controls(reflection));
        }
        // The tail of the controls in force, from the frame they came into force.
        dsp.tick(0.0);
        let Tail::Finite(tail) = dsp.tail(Idle::FLOOR) else {
            panic!("a finite tail")
        };
        let from = if moved.is_some() { moved_at } else { blown };
        let end = from + tail.get();

        let (node, cells) = flute(hz);
        let mut instance = Instance::new(node);
        if let Some(reflection) = moved {
            instance = instance.with_tweak_at(moved_at as u64, move || {
                cells
                    .reflection
                    .store(ReflectionPole::new(reflection).unwrap());
            });
        }
        let mut script = blocks(blown, Source::Constant(0.7));
        script.extend(blocks(end - blown + 64, Source::Silence));
        let out = ring(instance, CONTROLS, &script);

        let mut want = vec![0.7; blown];
        want.resize(end, 0.0);
        let mut dsp = dsp::Flute::<f64>::new(LowestPitch::DEFAULT, SampleRate::HZ_48000);
        dsp.retarget(&controls(-0.5));
        let (before, after) = want.split_at_mut(moved_at.min(end));
        dsp.process(before);
        if let Some(reflection) = moved {
            dsp.retarget(&controls(reflection));
        }
        dsp.process(after);
        assert!(want[end - 64..].iter().any(|&y| y != 0.0), "no ring");
        assert_cut_under_floor(&out[..end], &want, "the ring-out");
    }
}

#[test]
fn a_noisy_breath_after_the_ring_out_takes_its_noise_up_where_it_left_it_at_any_cut() {
    // At 2 kHz the ring-out is under the 24 000 frames of silence, so the flute is cleared inside
    // them, with a residue under the floor still in its bore.
    let (breath, silence) = (4_800, 24_000);
    let script = |frames: usize| {
        let mut script = Vec::new();
        for (length, signal) in [
            (breath, Source::Constant(0.7)),
            (silence, Source::Silence),
            (breath, Source::Constant(0.7)),
        ] {
            script.extend(
                (0..length)
                    .step_by(frames)
                    .map(|at| Step::new(frames.min(length - at), signal, Source::Silence)),
            );
        }
        script
    };
    let noisy = || {
        let (node, controls) = flute(2_000.0);
        controls.noise.store(unit(0.5));
        Instance::new(node)
    };
    let whole = ring(noisy(), CONTROLS, &script(64));
    // The dsp's flute, silenced between the breaths: its noise runs on from the first breath.
    let mut dsp = dsp::Flute::<f64>::new(LowestPitch::DEFAULT, SampleRate::HZ_48000);
    dsp.retarget(&dsp::FluteControls {
        frequency: Hz::new(2_000.0),
        noise: unit(0.5),
        ..dsp::FluteControls::DEFAULT
    });
    dsp.process(&mut vec![0.7; breath]);
    dsp.reset();
    let mut second = vec![0.7; breath];
    dsp.process(&mut second);
    let again = &whole[breath + silence..];
    assert!(again.iter().any(|y| y.abs() > 0.05), "no second tone");
    assert!(again != &whole[..breath], "the noise started again");
    assert_same_bits(again, &second, "the noise's place");
    for frames in [1, 17, 512] {
        let cut = ring(noisy(), CONTROLS, &script(frames));
        assert_same_bits(&cut, &whole, &format!("blocks of {frames}"));
        let shape = Shape {
            signals: 1,
            controls: CONTROLS,
        };
        let report =
            render_honouring_idle(noisy(), shape, RenderConfig::default(), &script(frames));
        assert!(report.skipped > 0, "never skipped in blocks of {frames}");
        let skipped: Vec<f64> = report.blocks.into_iter().flatten().collect();
        assert_same_bits(&skipped, &whole, &format!("skipped in blocks of {frames}"));
    }
}
