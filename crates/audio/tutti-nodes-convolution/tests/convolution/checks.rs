//! The checks every node passes, over a response of several partitions.

use crate::support::{cut, matrix, response, swap};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::FftFloat;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Shape, f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest,
    impulse_arrives_at_latency, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_convolution::{Convolver, Head, MatrixConvolver};
use tutti_units::Samples;

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

/// A decaying response of 100 frames, its first tap not zero.
fn taps() -> Vec<f64> {
    (0..100)
        .map(|n| 0.3 * 0.9_f64.powi(n) * if n % 3 == 0 { -1.0 } else { 1.0 })
        .collect()
}

fn convolver<F: Float + FftFloat>(head: Head) -> Instance<F> {
    let response = response(&[&taps()], cut(16, head));
    let (node, _) = Convolver::new(ChannelMap::STEREO, response, swap(0, 0)).unwrap();
    Instance::new(node)
}

fn true_stereo(head: Head) -> Instance<f64> {
    let h = taps();
    let response = matrix(2, 2, &[&h, &h, &h, &h], cut(16, head));
    let (node, _) =
        MatrixConvolver::new(ChannelMap::STEREO, ChannelMap::STEREO, response, swap(0, 0)).unwrap();
    Instance::new(node)
}

/// A node that is given a new response every `period` blocks of the script.
fn swapping(period: usize) -> Instance<f64> {
    let h = taps();
    let new = |gain: f64, h: &[f64]| {
        let h: Vec<f64> = h.iter().map(|t| gain * t).collect();
        response(&[&h], cut(16, Head::Direct))
    };
    let (node, mut handle) = Convolver::new(ChannelMap::STEREO, new(1.0, &h), swap(0, 40)).unwrap();
    Instance::new(node).with_tweak(move |block| {
        if block % period == 0 {
            let gain = if block % (2 * period) == 0 { 0.5 } else { -0.5 };
            // A publish in flight is refused, which drops it here.
            let _ = handle.publish(new(gain, &h));
        }
    })
}

fn checks(mut make: impl FnMut() -> Instance<f64>) {
    let config = RenderConfig::default();
    writes_every_output_sample(&mut make, SHAPE, config);
    non_finite_input_does_not_latch(&mut make, SHAPE, config);
    process_does_not_allocate(&mut make, SHAPE, config);
}

#[test]
fn the_convolver_writes_every_sample_allocates_nothing_and_clears_a_nan() {
    for head in [Head::Direct, Head::Latent] {
        checks(|| convolver(head));
    }
}

#[test]
fn the_matrix_convolver_writes_every_sample_allocates_nothing_and_clears_a_nan() {
    checks(|| true_stereo(Head::Latent));
}

#[test]
fn a_node_taking_new_responses_allocates_and_frees_nothing() {
    // A fade is under way in most blocks.
    checks(|| swapping(1));
}

#[test]
fn the_output_does_not_depend_on_the_cut_or_on_when_the_node_is_added() {
    let config = RenderConfig::default();
    for head in [Head::Direct, Head::Latent] {
        output_does_not_depend_on_the_cut(|| convolver::<f64>(head), SHAPE, config);
        output_does_not_depend_on_the_cut(|| true_stereo(head), SHAPE, config);
        for first in [3, 1_003] {
            first_call_equals_silence_before(|| convolver::<f64>(head), SHAPE, config, first);
            first_call_equals_silence_before(|| true_stereo(head), SHAPE, config, first);
        }
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_bits_of_dropping_them() {
    let script = sound_between_silences(64, 40);
    for head in [Head::Direct, Head::Latent] {
        for make in [convolver::<f64> as fn(Head) -> _, true_stereo] {
            let summary = idle_is_honest(|| make(head), SHAPE, RenderConfig::default(), &script);
            assert!(
                summary.skipped > 40,
                "skipped in {} blocks",
                summary.skipped
            );
        }
    }
}

/// The taps run directly, so the frames before the response are exactly zero, as the check asks: a
/// latent convolver writes the transform's rounding there.
#[test]
fn an_impulse_arrives_at_the_latency() {
    for delay in [0, 9] {
        impulse_arrives_at_latency(
            || {
                let taps = crate::support::taps(32, &[(delay, 1.0), (31, 0.5)]);
                let response = response::<f64>(&[&taps], cut(16, Head::Direct));
                let response = response.with_delay(Samples::new(delay)).unwrap();
                let (node, _) = Convolver::new(ChannelMap::STEREO, response, swap(0, 0)).unwrap();
                Instance::new(node)
            },
            SHAPE,
            RenderConfig::default(),
        );
    }
}

#[test]
fn the_two_widths_play_the_same() {
    f32_agrees_with_f64(
        || convolver::<f32>(Head::Latent),
        || convolver::<f64>(Head::Latent),
        SHAPE,
        RenderConfig::default(),
        1e-5,
    );
}

#[test]
fn a_fade_does_not_depend_on_the_cut_and_honouring_the_reports_across_one_changes_no_bit() {
    let config = RenderConfig::default();
    let swapped_at = |frame| {
        let new = response::<f64>(&[&[0.0, -0.5]], cut(16, Head::Direct));
        let (node, mut handle) = Convolver::new(
            ChannelMap::STEREO,
            response(&[&taps()], cut(16, Head::Direct)),
            swap(0, 100),
        )
        .unwrap();
        Instance::new(node).with_tweak_at(frame, move || {
            handle.publish(new).unwrap();
        })
    };
    output_does_not_depend_on_the_cut(|| swapped_at(200), SHAPE, config);
    let script = sound_between_silences(64, 40);
    let summary = idle_is_honest(|| swapping(7), SHAPE, config, &script);
    assert!(
        summary.skipped > 20,
        "skipped in {} blocks",
        summary.skipped
    );
}
