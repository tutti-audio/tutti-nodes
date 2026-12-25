//! The resonators report idle from what they store: far sooner than the longest ring over every
//! input, and never before the sound is under the floor.

use crate::support::{RATE, blocks, ring};
use tutti_dsp_waveguide as dsp;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, assert_same_bits, render_honouring_idle,
};
use tutti_nodes_idle::Idle;
use tutti_nodes_resonator::{
    BowedString, Brass, Clarinet, DoubleReed, Flute, HighestPitch, LowestPitch, PluckedString,
    WaveguideString,
};
use tutti_units::{Cents, Hz, Normalized, SampleRate, Seconds, Tail};

/// The most frames of silence a case renders.
const MOST: usize = 960_000;

pub(crate) fn rate() -> SampleRate {
    SampleRate::new(RATE).expect("a rate")
}

fn frames_of(tail: Tail) -> usize {
    match tail {
        Tail::Finite(frames) => frames.get(),
        Tail::None => 0,
        other => panic!("no ceiling: {other:?}"),
    }
}

/// The dsp's instrument that a node is read against.
pub(crate) struct Reference<S, T, C> {
    instrument: S,
    /// Steps the instrument a frame.
    tick: T,
    /// What the node counted before it asked the stored sound: the instrument's longest ring
    /// over every input.
    ceiling: C,
}

impl<S, T: Fn(&mut S, f64) -> f64, C: Fn(&S) -> Tail> Reference<S, T, C> {
    pub(crate) fn new(instrument: S, tick: T, ceiling: C) -> Self {
        Self {
            instrument,
            tick,
            ceiling,
        }
    }
}

/// Drives the node and its `reference` with `excite` and then silence. The node reports idle
/// within `1 / share` of the reference's ceiling, is the instrument bit for bit until then, and
/// the instrument stays under the floor from then on.
pub(crate) fn assert_idle_from_storage<S, T: Fn(&mut S, f64) -> f64, C: Fn(&S) -> Tail>(
    what: &str,
    instance: Instance<f64>,
    controls: usize,
    excite: Vec<Step>,
    reference: Reference<S, T, C>,
    share: f64,
) {
    let Reference {
        instrument: mut string,
        tick,
        ceiling,
    } = reference;
    // One silent block, so that the instrument is no longer driven when its ceiling is asked.
    let mut excite = excite;
    excite.extend(blocks(64, Source::Silence));
    let driven = excite.len() * 64;
    let input: Vec<f64> = (0..driven as u64)
        .map(|n| excite[n as usize / 64].signals[0].sample_at(0, 0, n))
        .collect();
    let expected: Vec<f64> = input.iter().map(|&x| tick(&mut string, x)).collect();
    let ceiling = frames_of(ceiling(&string));
    let silence = (2 * ceiling.div_ceil(64) * 64).min(MOST);
    let mut script = excite;
    script.extend(blocks(silence, Source::Silence));
    let shape = Shape {
        signals: 1,
        controls,
    };
    let seen = render_honouring_idle(instance, shape, RenderConfig::default(), &script);
    assert!(seen.skipped > 0, "{what}: never idle in {silence} frames");
    let idle_at = (script.len() - seen.skipped) * 64;
    let after = idle_at - driven;
    println!("{what}: idle {after} frames after its input, its ceiling {ceiling}");
    assert!(
        (after as f64) * share < ceiling as f64,
        "{what}: idle {after} frames after its input, its ceiling {ceiling}"
    );
    let out: Vec<f64> = seen.blocks.concat();
    for (n, &y) in expected.iter().enumerate() {
        assert_eq!(y.to_bits(), out[n].to_bits(), "{what}: frame {n}");
    }
    let rest: Vec<f64> = (0..silence).map(|_| tick(&mut string, 0.0)).collect();
    assert_cut_under_floor(&out[driven..], &rest, what);
}

/// Panics unless `out` is `dsp` bit for bit up to a frame from which `dsp` stays under the floor
/// and `out` is exact 0.
pub(crate) fn assert_cut_under_floor(out: &[f64], dsp: &[f64], what: &str) {
    let floor = Idle::FLOOR.to_amplitude().get();
    let cut = out
        .iter()
        .zip(dsp)
        .position(|(y, want)| y.to_bits() != want.to_bits())
        .unwrap_or(dsp.len());
    for (n, &want) in dsp.iter().enumerate().skip(cut) {
        assert!(
            want.abs() <= floor,
            "{what}: cut at {cut}, the dsp gives {want:e} at frame {n}"
        );
        let got = out.get(n).copied().unwrap_or(0.0);
        assert_eq!(got, 0.0, "{what}: cut at {cut}, frame {n}");
    }
}

fn burst(frames: usize, signal: Source) -> Vec<Step> {
    blocks(frames, signal)
}

fn lowest(hz: f64) -> LowestPitch {
    LowestPitch::new(Hz::new(hz)).expect("a pitch")
}

fn highest(hz: f64) -> HighestPitch {
    HighestPitch::new(Hz::new(hz)).expect("a pitch")
}

#[test]
fn a_plucked_string_reports_idle_from_what_it_stores() {
    let (node, _controls) = PluckedString::<f64>::new(Hz::new(220.0), Seconds::new(2.0));
    let mut string = dsp::KarplusStrong::<f64>::new(LowestPitch::DEFAULT, rate());
    string.retarget(&dsp::KarplusStrongControls {
        frequency: Hz::new(220.0),
        decay: Some(Seconds::new(2.0)),
        loss: dsp::StringLoss::Average(dsp::DecayStretch::AVERAGE),
        ..dsp::KarplusStrongControls::DEFAULT
    });
    assert_idle_from_storage(
        "pluck",
        Instance::new(node),
        3,
        burst(256, Source::Noise(0.5)),
        Reference::new(string, |s, x| s.tick(x), |s| s.tail(Idle::FLOOR)),
        1.5,
    );
}

#[test]
fn a_waveguide_string_reports_idle_from_what_it_stores() {
    let (node, _controls) = WaveguideString::<f64>::new(Hz::new(220.0), Seconds::new(2.0));
    let mut string = dsp::WaveguideString::<f64>::new(LowestPitch::DEFAULT, rate());
    string.retarget(&dsp::WaveguideControls {
        frequency: Hz::new(220.0),
        decay: Some(Seconds::new(2.0)),
        loss: dsp::StringLoss::Average(dsp::DecayStretch::AVERAGE),
        ..dsp::WaveguideControls::DEFAULT
    });
    assert_idle_from_storage(
        "waveguide",
        Instance::new(node),
        4,
        burst(256, Source::Noise(0.5)),
        Reference::new(string, |s, x| s.tick(x), |s| s.tail(Idle::FLOOR)),
        1.5,
    );
}

#[test]
fn a_bowed_string_reports_idle_from_what_it_stores() {
    let (node, _controls) = BowedString::<f64>::new(Hz::new(220.0), lowest(55.0), highest(1_000.0));
    let mut string = dsp::BowedString::<f64>::new(lowest(55.0), highest(1_000.0), rate());
    string.retarget(&dsp::BowedControls {
        frequency: Hz::new(220.0),
        ..dsp::BowedControls::DEFAULT
    });
    assert_idle_from_storage(
        "bowed string",
        Instance::new(node),
        6,
        burst(9_600, Source::Constant(0.2)),
        Reference::new(
            string,
            |s, x| s.tick(x, Normalized::clamped(0.5)),
            |s| s.tail(Idle::FLOOR),
        ),
        3.0,
    );
}

#[test]
fn a_clarinet_reports_idle_from_what_it_stores() {
    let (node, _controls) = Clarinet::<f64>::new(Hz::new(220.0));
    let mut clarinet = dsp::Clarinet::<f64>::new(LowestPitch::DEFAULT, rate());
    clarinet.retarget(&dsp::ClarinetControls {
        frequency: Hz::new(220.0),
        ..dsp::ClarinetControls::DEFAULT
    });
    assert_idle_from_storage(
        "clarinet",
        Instance::new(node),
        3,
        burst(9_600, Source::Constant(0.6)),
        Reference::new(clarinet, |s, x| s.tick(x), |s| s.tail(Idle::FLOOR)),
        100.0,
    );
}

#[test]
fn a_flute_reports_idle_from_what_it_stores() {
    let (node, _controls) = Flute::<f64>::new(Hz::new(440.0));
    let mut flute = dsp::Flute::<f64>::new(LowestPitch::DEFAULT, rate());
    flute.retarget(&dsp::FluteControls::DEFAULT);
    assert_idle_from_storage(
        "flute",
        Instance::new(node),
        4,
        burst(9_600, Source::Constant(0.7)),
        Reference::new(flute, |s, x| s.tick(x), |s| s.tail(Idle::FLOOR)),
        1.15,
    );
}

#[test]
fn a_brass_instrument_reports_idle_from_what_it_stores() {
    let (node, _controls) = Brass::<f64>::new(Hz::new(466.0), lowest(55.0), highest(1_200.0));
    // The bore of the eighth harmonic of the lowest note.
    let mut brass = dsp::Brass::<f64>::new(lowest(55.0 / 8.0), highest(1_200.0), rate());
    let pitch = Hz::new(466.0);
    let lip = dsp::BrassControls::lip_for(pitch);
    brass.retarget(&dsp::BrassControls {
        frequency: Hz::new(pitch.get() / 4.0),
        lip: Hz::new(lip.get() * Cents::new(0.0).to_pitch_ratio()),
        ..dsp::BrassControls::DEFAULT
    });
    assert_idle_from_storage(
        "brass",
        Instance::new(node),
        4,
        burst(9_600, Source::Constant(0.55)),
        Reference::new(brass, |s, x| s.tick(x), |s| s.tail(Idle::FLOOR)),
        2.0,
    );
}

#[test]
fn a_double_reed_reports_idle_from_what_it_stores() {
    let (node, _controls) = DoubleReed::<f64>::new(Hz::new(440.0), lowest(55.0), highest(1_500.0));
    let mut reed = dsp::DoubleReed::<f64>::new(lowest(55.0), highest(1_500.0), rate());
    reed.retarget(&dsp::DoubleReedControls::DEFAULT);
    assert_idle_from_storage(
        "double reed",
        Instance::new(node),
        5,
        burst(9_600, Source::Constant(0.6)),
        Reference::new(reed, |s, x| s.tick(x), |s| s.tail(Idle::FLOOR)),
        2.0,
    );
}

#[test]
fn what_a_resonator_stores_is_dropped_at_the_same_frame_at_any_cut() {
    // A short decay, so the string is under the floor well inside the silence, with a residue.
    let (burst, silence) = (256, 16_384);
    let played = |frames: usize| {
        let mut script = Vec::new();
        for (length, signal) in [(burst, Source::Noise(0.5)), (silence, Source::Silence)] {
            script.extend(
                (0..length)
                    .step_by(frames)
                    .map(|at| Step::new(frames.min(length - at), signal, Source::Silence)),
            );
        }
        let (node, _controls) = WaveguideString::<f64>::new(Hz::new(220.0), Seconds::new(0.1));
        ring(Instance::new(node), 4, &script)
    };
    let whole = played(64);
    assert!(
        whole[burst..].iter().any(|&y| y != 0.0) && whole[burst + silence - 1] == 0.0,
        "the string rings and is dropped inside the silence"
    );
    for frames in [1, 17, 512] {
        assert_same_bits(&played(frames), &whole, &format!("blocks of {frames}"));
    }
}
