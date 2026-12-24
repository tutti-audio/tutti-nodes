//! The brass instrument and the double reed: the pitch each sounds, its stream against the dsp's,
//! its control inputs, its latency and its silence once the breath stops.

use crate::support::{RATE, blocks, cents, driven, partial, ring};
use crate::tail::assert_cut_under_floor;
use tutti_buffers::Float;
use tutti_dsp_waveguide as dsp;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, assert_same_bits, render_honouring_idle,
};
use tutti_nodes_idle::Idle;
use tutti_nodes_resonator::{
    ApexRatio, Brass, BrassControls, DoubleReed, DoubleReedControls, Harmonic, HighestPitch,
    LipDamping, LowestPitch, OversamplingFactor, PressureRecovery, RadiationLoss, ReedAperture,
    ReflectionPole,
};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
use tutti_units::{Cents, Hz, SampleRate, Tail};

/// The signal is the mouth pressure; then the pitch, lip offset, damping and reflection inputs.
const BRASS: usize = 4;

/// The signal is the mouth pressure; then the frequency, aperture, recovery, apex and loss inputs.
const REED: usize = 5;

fn lowest(hz: f64) -> LowestPitch {
    LowestPitch::new(Hz::new(hz)).expect("a pitch")
}

fn highest(hz: f64) -> HighestPitch {
    HighestPitch::new(Hz::new(hz)).expect("a pitch")
}

pub(crate) fn brass<F: Float>(hz: f64, top: f64) -> (Brass<F>, BrassControls) {
    Brass::new(Hz::new(hz), lowest(55.0), highest(top))
}

/// The dsp's bore as the node builds it for notes from 55 Hz: its longest is the lowest note's
/// eighth harmonic's.
fn played_brass(top: f64, factor: Option<Option<OversamplingFactor>>) -> dsp::Brass<f64> {
    let (lowest, highest) = (lowest(55.0 / 8.0), highest(top));
    match factor {
        None => dsp::Brass::new(lowest, highest, SampleRate::HZ_48000),
        Some(factor) => {
            dsp::Brass::with_oversampling(lowest, highest, SampleRate::HZ_48000, factor)
        }
    }
}

fn harmonic(n: u8) -> Harmonic {
    Harmonic::new(n).expect("a harmonic")
}

/// The pitch `brass` sounds over the last 16 384 frames of `seconds` of a steady pressure, near
/// `near` Hz.
fn sounded(node: Brass<f64>, near: f64, seconds: f64, pressure: f64) -> f64 {
    let frames = (seconds * RATE) as usize;
    let script = blocks(frames, Source::Constant(pressure));
    let out = ring(Instance::new(node), BRASS, &script)[frames - 16_384..].to_vec();
    let (got, level) = partial(&out, near);
    assert!(level > 1e-3, "{near} Hz: level {level}");
    got
}

pub(crate) fn reed<F: Float>(hz: f64) -> (DoubleReed<F>, DoubleReedControls) {
    DoubleReed::new(Hz::new(hz), lowest(55.0), highest(2_000.0))
}

fn brass_latency(mut node: Brass<f64>) -> usize {
    let (declaration, _) =
        prepare_alone(&mut node, &RenderConfig::default()).expect("the node prepares");
    declaration.latency().get().get()
}

/// A second of a steady pressure, the last 16 384 frames.
fn steady(instance: Instance<f64>, controls: usize, pressure: f64) -> Vec<f64> {
    let script = blocks(48_000, Source::Constant(pressure));
    ring(instance, controls, &script)[31_616..].to_vec()
}

#[test]
fn a_brass_instrument_sounds_its_pitch_to_3_5_cents_on_each_harmonic() {
    // The dsp's bound: harmonics 1 to 8 of a bore from 55 to 466 Hz, at pressures from 0.2 to 4,
    // at the factor the range takes. A bore under 116.5 Hz takes two seconds to speak.
    for (note, n, pressure, top, seconds) in [
        (55.0, 1, 0.8, 1_200.0, 3.0),
        (233.0, 1, 0.5, 1_200.0, 1.0),
        (466.0, 4, 0.5, 1_200.0, 1.0),
        (440.0, 8, 0.5, 1_200.0, 3.0),
        (699.0, 6, 0.8, 1_200.0, 1.0),
        (932.0, 2, 1.5, 1_200.0, 1.0),
        (2_330.0, 5, 1.0, 6_000.0, 1.0),
    ] {
        let (node, controls) = brass::<f64>(note, top);
        controls.harmonic.store(harmonic(n));
        let got = sounded(node, note, seconds, pressure);
        let off = cents(got, note);
        assert!(
            off.abs() < 3.5,
            "{note} Hz on harmonic {n}: {got} Hz, {off} cents off"
        );
    }
}

#[test]
fn a_harmonic_is_a_number_from_1_to_8() {
    check_range_contract(&RangeContract {
        new: Harmonic::new,
        get: u8::from,
        valid: &[1, 4, 8],
        invalid: &[0, 9, u8::MAX],
    });
    assert_eq!(Harmonic::default().get(), 4);
    // Every harmonic is a step of the cell, and reads back.
    for n in 1..=8 {
        let cell = tutti_param::Param::new(harmonic(n));
        assert_eq!(cell.load().get(), n);
    }
}

#[test]
fn a_low_note_keeps_its_bore_on_every_harmonic() {
    // 110 Hz on the eighth harmonic is a bore of 13.75 Hz, under the lowest note of 55 Hz.
    let (node, controls) = brass::<f64>(110.0, 1_200.0);
    controls.harmonic.store(harmonic(8));
    let script = blocks(8_192, Source::Noise(0.8));
    let out = ring(Instance::new(node), BRASS, &script);
    let mut played = played_brass(1_200.0, None);
    played.retarget(&dsp::BrassControls {
        frequency: Hz::new(13.75),
        lip: dsp::BrassControls::lip_for(Hz::new(110.0)),
        ..dsp::BrassControls::DEFAULT
    });
    let mut want: Vec<f64> = (0..8_192)
        .map(|n| Source::Noise(0.8).sample_at(0, 0, n))
        .collect();
    played.process(&mut want);
    assert!(want.iter().any(|&y| y != 0.0), "no sound");
    assert_same_bits(&out, &want, "a bore under the lowest note");
}

#[test]
fn a_write_to_the_pitch_alone_moves_a_brass_instruments_note() {
    let (node, controls) = brass::<f64>(466.0, 1_200.0);
    let cell = controls.pitch.clone();
    let instance = Instance::new(node).with_tweak_at(48_000, move || cell.store(Hz::new(587.0)));
    let out = ring(instance, BRASS, &blocks(96_000, Source::Constant(0.5)));
    // The last 16 384 frames before the write, and of the stream.
    for (end, note) in [(48_000, 466.0), (96_000, 587.0)] {
        let (got, level) = partial(&out[end - 16_384..end], note);
        assert!(level > 1e-3, "{note} Hz: level {level}");
        let off = cents(got, note);
        assert!(off.abs() < 3.5, "{note} Hz: {got} Hz, {off} cents off");
    }
}

#[test]
fn a_lip_offset_bends_a_brass_instruments_note() {
    let bent = |offset: f64| {
        let (node, controls) = brass::<f64>(466.0, 1_200.0);
        controls.lip_offset.store(Cents::new(offset));
        cents(sounded(node, 466.0, 1.0, 0.5), 466.0)
    };
    let (down, unbent, up) = (bent(-100.0), bent(0.0), bent(100.0));
    assert!(unbent.abs() < 3.5, "unbent: {unbent}");
    // The model bends further up than down.
    assert!(
        down < unbent - 0.75 && up > unbent + 8.0,
        "bent {down}, {unbent}, {up} cents"
    );
    // Lips bent a little stay on the harmonic.
    assert!(down > -100.0 && up < 100.0, "{down}, {up}");
}

#[test]
fn a_double_reed_sounds_its_pitch_to_3_5_cents() {
    // The dsp's bound: 58 Hz to 2 kHz at a pressure from 0.36 to 1.5 with the default reed and bore.
    // The reed speaks from about 0.4 at 880 Hz.
    for hz in [58.27, 220.0, 440.0, 880.0, 1_500.0] {
        let (node, _) = reed::<f64>(hz);
        let out = steady(Instance::new(node), REED, 0.5);
        let (got, level) = partial(&out, hz);
        assert!(level > 1e-3, "{hz} Hz: level {level}");
        let off = cents(got, hz);
        assert!(off.abs() < 3.5, "{hz} Hz: {got} Hz, {off} cents off");
    }
}

#[test]
fn the_brass_is_the_dsps_brass_at_its_controls() {
    for (top, factor) in [
        (1_200.0, None),
        (6_000.0, None),
        (1_200.0, Some(Some(OversamplingFactor::X2))),
    ] {
        let (mut node, controls) = brass::<f64>(349.5, top);
        if let Some(Some(factor)) = factor {
            node = node.with_oversampling(Some(factor));
        }
        controls.harmonic.store(harmonic(3));
        controls.lip_offset.store(Cents::new(-30.0));
        controls.damping.store(LipDamping::new(0.08).unwrap());
        controls
            .reflection
            .store(ReflectionPole::new(-0.6).unwrap());
        let script = blocks(8_192, Source::Noise(0.8));
        let out = ring(Instance::new(node), BRASS, &script);
        let mut played = played_brass(top, factor);
        let lip = dsp::BrassControls::lip_for(Hz::new(349.5)).get();
        played.retarget(&dsp::BrassControls {
            frequency: Hz::new(116.5),
            lip: Hz::new(lip * (-30.0_f64 / 1_200.0).exp2()),
            damping: LipDamping::new(0.08).unwrap(),
            reflection: ReflectionPole::new(-0.6).unwrap(),
        });
        let mut want: Vec<f64> = (0..8_192)
            .map(|n| Source::Noise(0.8).sample_at(0, 0, n))
            .collect();
        played.process(&mut want);
        assert!(want.iter().any(|&y| y != 0.0), "no sound");
        assert_same_bits(&out, &want, "the dsp's brass");
    }
}

fn reed_dsp(controls: &dsp::DoubleReedControls) -> dsp::DoubleReed<f64> {
    let mut played =
        dsp::DoubleReed::<f64>::new(lowest(55.0), highest(2_000.0), SampleRate::HZ_48000);
    played.retarget(controls);
    played
}

#[test]
fn the_double_reed_is_the_dsps_at_its_controls() {
    let (node, controls) = reed::<f64>(330.0);
    controls.aperture.store(ReedAperture::new(0.2).unwrap());
    controls.recovery.store(PressureRecovery::new(0.3).unwrap());
    controls.apex.store(ApexRatio::new(0.4).unwrap());
    controls.loss.store(RadiationLoss::new(0.05).unwrap());
    let script = blocks(8_192, Source::Constant(0.55));
    let out = ring(Instance::new(node), REED, &script);
    let mut played = reed_dsp(&dsp::DoubleReedControls {
        frequency: Hz::new(330.0),
        reed: dsp::DoubleReedFlow::new(
            ReedAperture::new(0.2).unwrap(),
            PressureRecovery::new(0.3).unwrap(),
        ),
        apex: ApexRatio::new(0.4).unwrap(),
        loss: RadiationLoss::new(0.05).unwrap(),
    });
    let mut want = vec![0.55; 8_192];
    played.process(&mut want);
    assert!(want.iter().any(|y| y.abs() > 0.01), "no sound");
    assert_same_bits(&out, &want, "the dsp's double reed");
}

/// The node's output for `values` in its cells, with `input` on one control input if given.
type Played = dyn Fn(&[f64], Option<(usize, f64)>) -> Vec<f64>;

/// Each control input moves its cell: a cell moved and the same move on the input give the same
/// stream, which is not that of the cells as they were.
fn inputs_add(base: &[f64], moves: &[(usize, f64, f64)], played: &Played) {
    let plain = played(base, None);
    for &(index, offset, to) in moves {
        let mut moved = base.to_vec();
        moved[index] = to;
        let cell = played(&moved, None);
        assert!(cell != plain, "control {index}: the write is not heard");
        let input = played(base, Some((index, offset)));
        assert_same_bits(&input, &cell, &format!("control input {index}"));
    }
}

fn with_input(input: Option<(usize, f64)>) -> Vec<Step> {
    let script = blocks(4_096, Source::Constant(0.6));
    match input {
        Some((index, offset)) => driven(script, index, Source::Constant(offset)),
        None => script,
    }
}

#[test]
fn each_control_input_of_a_brass_instrument_adds_to_its_cell() {
    // An octave on the pitch's input; the others are added.
    inputs_add(
        &[233.0, 25.0, 0.0625, -0.5],
        &[
            (0, 1.0, 466.0),
            (1, 50.0, 75.0),
            (2, 0.0625, 0.125),
            (3, 0.25, -0.25),
        ],
        &|values, input| {
            let (node, controls) = brass::<f64>(values[0], 1_200.0);
            controls.lip_offset.store(Cents::new(values[1]));
            controls.damping.store(LipDamping::new(values[2]).unwrap());
            controls
                .reflection
                .store(ReflectionPole::new(values[3]).unwrap());
            ring(Instance::new(node), BRASS, &with_input(input))
        },
    );
}

#[test]
fn each_control_input_of_a_double_reed_adds_to_its_cell() {
    inputs_add(
        &[220.0, 0.25, 0.5, 0.3125, 0.03125],
        &[
            (0, 1.0, 440.0),
            (1, 0.0625, 0.3125),
            (2, 0.25, 0.75),
            (3, 0.0625, 0.375),
            (4, 0.03125, 0.0625),
        ],
        &|values, input| {
            let (node, controls) = reed::<f64>(values[0]);
            controls
                .aperture
                .store(ReedAperture::new(values[1]).unwrap());
            controls
                .recovery
                .store(PressureRecovery::new(values[2]).unwrap());
            controls.apex.store(ApexRatio::new(values[3]).unwrap());
            controls.loss.store(RadiationLoss::new(values[4]).unwrap());
            ring(Instance::new(node), REED, &with_input(input))
        },
    );
}

#[test]
fn a_brass_instrument_declares_the_dsps_latency() {
    // None up to 1.8 kHz at 48 kHz, the half-bands' of a factor of 2 or 4 above, and that of a
    // factor set on the node.
    for (top, factor, delayed) in [
        (1_200.0, None, false),
        (3_000.0, None, true),
        (6_000.0, None, true),
        (6_000.0, Some(None), false),
        (1_200.0, Some(Some(OversamplingFactor::X8)), true),
    ] {
        let (mut node, _) = brass::<f64>(466.0, top);
        if let Some(factor) = factor {
            node = node.with_oversampling(factor);
        }
        let played = played_brass(top, factor);
        let latency = brass_latency(node);
        assert_eq!(
            latency,
            played.latency().get().get(),
            "{top} Hz, {factor:?}"
        );
        assert_eq!(latency > 0, delayed, "{top} Hz, {factor:?}");
    }
}

/// Renders `blown` frames of breath and then silence past twice `ring`, honouring the reports, and
/// compares it with `want`, the dsp's stream of the same pressure: the same bits to `ring` frames
/// after the breath, under the floor past them, and exactly 0 at the end.
fn rests_after(
    instance: Instance<f64>,
    controls: usize,
    blown: usize,
    ring: usize,
    mut want: impl FnMut(&mut [f64]),
) {
    let pressure = 0.625;
    let silent = 2 * ring + 4_096;
    let mut script = blocks(blown, Source::Constant(pressure));
    script.extend(blocks(silent, Source::Silence));
    let shape = Shape {
        signals: 1,
        controls,
    };
    let report = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
    let out: Vec<f64> = report.blocks.into_iter().flatten().collect();
    let mut dsp = vec![0.0; blown + silent];
    dsp[..blown].fill(pressure);
    want(&mut dsp);
    assert!(out[..blown].iter().any(|y| y.abs() > 0.01), "no tone");
    assert_cut_under_floor(&out[..blown + ring], &dsp[..blown + ring], "the ring-out");
    let floor = pressure * Idle::FLOOR.to_amplitude().get();
    for (n, y) in out.iter().enumerate().skip(blown + ring) {
        assert!(y.abs() <= floor, "frame {n}: {y}");
    }
    assert!(report.skipped > 0, "never skipped within {silent} frames");
    assert!(out[out.len() - 64..].iter().all(|&y| y == 0.0));
}

fn finite(tail: Tail) -> usize {
    let Tail::Finite(tail) = tail else {
        panic!("a finite tail")
    };
    tail.get()
}

#[test]
fn a_brass_instrument_rings_as_the_dsps_for_its_tail_and_latency_and_then_rests() {
    let blown = 4_800;
    // At a factor of 1 and at the factor of 4, whose half-bands delay the ring.
    for top in [1_200.0, 6_000.0] {
        let make = || {
            let mut played = played_brass(top, None);
            played.retarget(&dsp::BrassControls {
                frequency: Hz::new(233.0),
                lip: dsp::BrassControls::lip_for(Hz::new(932.0)),
                ..dsp::BrassControls::DEFAULT
            });
            played
        };
        let mut probe = make();
        probe.process(&mut vec![0.625; blown]);
        probe.tick(0.0);
        let ring = finite(probe.tail(Idle::FLOOR)) + probe.latency().get().get();
        let (node, controls) = brass::<f64>(932.0, top);
        controls.harmonic.store(harmonic(4));
        let mut played = make();
        rests_after(Instance::new(node), BRASS, blown, ring, |block| {
            played.process(block);
        });
    }
}

#[test]
fn a_double_reed_rings_as_the_dsps_for_its_tail_and_then_rests() {
    let blown = 4_800;
    let controls = dsp::DoubleReedControls {
        frequency: Hz::new(1_500.0),
        ..dsp::DoubleReedControls::DEFAULT
    };
    let mut probe = reed_dsp(&controls);
    probe.process(&mut vec![0.625; blown]);
    probe.tick(0.0);
    let ring = finite(probe.tail(Idle::FLOOR));
    let (node, _) = reed::<f64>(1_500.0);
    let mut played = reed_dsp(&controls);
    rests_after(Instance::new(node), REED, blown, ring, |block| {
        played.process(block);
    });
}
