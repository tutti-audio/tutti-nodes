//! The checks every node passes, over every kind of node, both widths, mono and stereo, with and
//! without oversampling.

use crate::support::{Kind, node};
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{Antialiasing, Curve, SecondOrderCurve, Waveshape};
use tutti_graph_contract::{
    Instance, LatencyBy, f32_agrees_with_f64, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_distortion::BitCrusher;
use tutti_units::{SampleRate, Samples};

/// The curves of the waveshaper, each memoryless, and the two orders of antialiasing.
fn shapes() -> Vec<Waveshape> {
    let mut shapes: Vec<Waveshape> = [
        Curve::Tanh,
        Curve::Atan,
        Curve::Softsign,
        Curve::HardClip,
        Curve::TriangleFold,
        Curve::Crush,
        Curve::SoftCrush,
        Curve::TanhClip,
    ]
    .into_iter()
    .map(Waveshape::new)
    .collect();
    shapes.push(Waveshape::new(Curve::Tanh).with_first_order_antialiasing());
    shapes.push(Waveshape::second_order(SecondOrderCurve::Softsign));
    shapes
}

fn kinds() -> Vec<Kind> {
    let mut kinds: Vec<Kind> = shapes().into_iter().map(Kind::Shaper).collect();
    kinds.extend([Kind::Clipper, Kind::Tube, Kind::Hysteresis, Kind::Crusher]);
    kinds
}

/// The factors a check runs at: none, and the first and the last of the dsp's.
const FACTORS: [Option<OversamplingFactor>; 3] = [
    None,
    Some(OversamplingFactor::X2),
    Some(OversamplingFactor::X8),
];

fn every_check<F: Float>(map: ChannelMap) {
    let config = RenderConfig::default();
    for kind in kinds() {
        // The crusher has no oversampler: a single factor covers it.
        let factors: &[Option<OversamplingFactor>] = if matches!(kind, Kind::Crusher) {
            &FACTORS[..1]
        } else {
            &FACTORS
        };
        for &factor in factors {
            let shape = kind.shape();
            let make = || node::<F>(kind, map, factor, true);
            writes_every_output_sample(make, shape, config).unwrap();
            non_finite_input_does_not_latch(make, shape, config).unwrap();
            silent_control_equals_knob(make, shape, config).unwrap();
            output_does_not_depend_on_the_cut(make, shape, config).unwrap();
            process_does_not_allocate(make, shape, config).unwrap();
        }
    }
}

#[test]
fn every_node_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn every_node_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn every_node_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn every_node_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

/// The first response is at the declared latency for a node whose response starts at its first
/// frame: no oversampling and no antialiasing order, whose half frame of delay the first response
/// does not wait for (`oversampling::the_first_order_delays_by_half_a_frame`), and not the tube
/// stage, whose rest output is not exactly 0 (`circuits::the_tube_stage_answers_an_impulse_at_the_declared_latency`).
/// The crusher's cells stay where they are, because it captures a frame only every `hold` frames.
#[test]
fn an_impulse_arrives_at_the_declared_latency_of_a_node_with_no_delay_of_its_own() {
    let config = RenderConfig::default();
    for kind in kinds() {
        let shaped =
            matches!(kind, Kind::Shaper(shape) if shape.antialiasing() != Antialiasing::Off);
        if shaped || matches!(kind, Kind::Tube) {
            continue;
        }
        let make = || node::<f64>(kind, ChannelMap::MONO, None, false);
        latency_is_as_declared(make, kind.shape(), config, LatencyBy::Onset).unwrap();
        let make = || node::<f32>(kind, ChannelMap::STEREO, None, false);
        latency_is_as_declared(make, kind.shape(), config, LatencyBy::Onset).unwrap();
    }
}

/// The response of a waveshaper that delays by a linear-phase filter (the half-band oversampler) or
/// by half a frame (the first order of antialiasing, the second's mean of three) is centred on the
/// declared latency. A curve applied to a symmetric response keeps it symmetric, so the check holds
/// for every curve and not only for a nearly linear one. The circuits keep a state a filter of
/// the oversampler does not make symmetric, and the tube stage's rest output is not exactly 0.
#[test]
fn an_impulse_is_centred_on_the_declared_latency_of_a_waveshaper_that_delays_it() {
    let config = RenderConfig::default();
    for kind in kinds() {
        let Kind::Shaper(shape) = kind else { continue };
        for factor in FACTORS {
            if factor.is_none() && shape.antialiasing() == Antialiasing::Off {
                continue;
            }
            let make = || node::<f64>(kind, ChannelMap::MONO, factor, false);
            latency_is_as_declared(make, kind.shape(), config, LatencyBy::Centre).unwrap();
            let make = || node::<f32>(kind, ChannelMap::STEREO, factor, false);
            latency_is_as_declared(make, kind.shape(), config, LatencyBy::Centre).unwrap();
        }
    }
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        for kind in kinds() {
            let make = || node::<f32>(kind, ChannelMap::MONO, Some(OversamplingFactor::X4), true);
            writes_every_output_sample(make, kind.shape(), config).unwrap();
            non_finite_input_does_not_latch(make, kind.shape(), config).unwrap();
            silent_control_equals_knob(make, kind.shape(), config).unwrap();
            output_does_not_depend_on_the_cut(make, kind.shape(), config).unwrap();
        }
    }
}

/// The bound on the difference of the f32 and f64 output of each node over noise of amplitude 0.5
/// while its cells move: a few units in the last place of an f32 at an output of a few units for
/// the memoryless curves, and the looser figure of each circuit's dsp (the diode clipper follows
/// its f64 form to 3e-4 of the peak at the extremes of its range).
fn width_bound(kind: Kind) -> f64 {
    match kind {
        Kind::Shaper(shape) if shape.antialiasing() == Antialiasing::SecondOrder => 1e-4,
        Kind::Shaper(_) => 1e-5,
        Kind::Clipper | Kind::Tube | Kind::Hysteresis => 1e-3,
        Kind::Crusher => 0.0,
    }
}

#[test]
fn the_two_widths_play_the_same_stream_for_every_node_that_is_continuous() {
    let config = RenderConfig::default();
    for kind in kinds() {
        // A staircase turns a rounding of the input into a whole step, and the crusher is one.
        if matches!(kind, Kind::Crusher) || kind_is_staircase(kind) {
            continue;
        }
        for factor in FACTORS {
            f32_agrees_with_f64(
                || node::<f32>(kind, ChannelMap::STEREO, factor, true),
                || node::<f64>(kind, ChannelMap::STEREO, factor, true),
                kind.shape(),
                config,
                None,
                width_bound(kind),
            )
            .unwrap();
        }
    }
}

fn kind_is_staircase(kind: Kind) -> bool {
    matches!(kind, Kind::Shaper(shape) if matches!(shape.curve(), Curve::Crush | Curve::SoftCrush))
}

/// A crusher rounds the input to a level, so the two widths differ by a whole step where the input
/// of one lies on a side of a boundary the other does not: at a fixed depth of 8 bits, by at most one
/// step of 1/128.
#[test]
fn the_two_widths_of_a_crusher_differ_by_at_most_one_step() {
    let config = RenderConfig::default();
    let (a, b) = (
        || {
            let (node, _) = BitCrusher::<f32>::new(ChannelMap::STEREO);
            Instance::new(node)
        },
        || {
            let (node, _) = BitCrusher::<f64>::new(ChannelMap::STEREO);
            Instance::new(node)
        },
    );
    f32_agrees_with_f64(
        a,
        b,
        Kind::Crusher.shape(),
        config,
        None,
        1.0 / 128.0 + 1e-12,
    )
    .unwrap();
}
