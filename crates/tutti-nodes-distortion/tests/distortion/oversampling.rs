//! The oversampler: the latency it adds, a unity gain, the aliasing it removes, and the delay of
//! the antialiasing orders.

use crate::support::{Kind, amplitude, samples, script};
use tutti_buffers::ChannelMap;
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{Curve, SecondOrderCurve, Waveshape};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Instance, Source};
use tutti_nodes_distortion::Waveshaper;
use tutti_units::Drive;

/// A mono f64 waveshaper of `shape` at `drive` and `factor`, and its kind.
fn waveshaper_with_kind(
    shape: Waveshape,
    drive: f64,
    factor: Option<OversamplingFactor>,
) -> (Instance<f64>, Kind) {
    let (shaper, controls) = Waveshaper::<f64>::new(ChannelMap::MONO, shape, factor);
    controls.drive.store(Drive::new(drive));
    (Instance::new(shaper), Kind::Shaper(shape))
}

/// The latency, in frames, a node of `shape` at `factor` declares.
fn latency(shape: Waveshape, factor: Option<OversamplingFactor>) -> usize {
    let (mut shaper, _) = Waveshaper::<f64>::new(ChannelMap::MONO, shape, factor);
    let (declaration, _) = prepare_alone(&mut shaper, &RenderConfig::default()).unwrap();
    declaration.latency().get().get()
}

const AT: usize = 37;

#[test]
fn the_latency_is_the_round_trip_of_the_oversampler_in_frames() {
    let tanh = Waveshape::new(Curve::Tanh);
    assert_eq!(latency(tanh, None), 0);
    // The half-band cascades of 100 dB at 48 kHz: a linear-phase filter of 131 taps at twice the
    // rate has a delay of 65 frames, and the later stages add 7 and 3 frames of the base rate.
    assert_eq!(latency(tanh, Some(OversamplingFactor::X2)), 65);
    assert_eq!(latency(tanh, Some(OversamplingFactor::X4)), 72);
    assert_eq!(latency(tanh, Some(OversamplingFactor::X8)), 75);
}

#[test]
fn an_impulse_through_a_nearly_linear_curve_is_centred_on_the_latency_and_has_unit_dc_gain() {
    // Tanh at a drive of 0.001 is linear to 1e-6: the response is the impulse response of the
    // round trip times the drive, a symmetric (linear-phase) filter whose taps sum to 1.
    for factor in [
        OversamplingFactor::X2,
        OversamplingFactor::X4,
        OversamplingFactor::X8,
    ] {
        let tanh = Waveshape::new(Curve::Tanh);
        let latency = latency(tanh, Some(factor));
        let (instance, kind) = waveshaper_with_kind(tanh, 0.001, Some(factor));
        let out = samples(
            instance,
            kind,
            &script(4, 128, Source::Impulse(AT as u64), Source::Silence),
        );
        let centre = AT + latency;
        let peak = (0..out.len())
            .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
            .unwrap();
        assert_eq!(peak, centre, "{factor:?}");
        for k in 1..=latency {
            let (before, after) = (out[centre - k], out[centre + k]);
            assert!(
                (before - after).abs() < 1e-8 * out[centre],
                "{factor:?} at {k}"
            );
        }
        let sum: f64 = out.iter().sum();
        assert!(
            (sum / 0.001 - 1.0).abs() < 1e-6,
            "{factor:?}: {}",
            sum / 0.001
        );
    }
}

#[test]
fn the_first_order_delays_by_half_a_frame() {
    // The mean of a linear curve over the segment between two inputs is their average: an impulse
    // of 1 gives d / 2 twice, a centre of 37.5 frames, which the node declares as 1 frame.
    let shape = Waveshape::new(Curve::Tanh).with_first_order_antialiasing();
    assert_eq!(latency(shape, None), 1);
    let (instance, kind) = waveshaper_with_kind(shape, 0.001, None);
    let out = samples(
        instance,
        kind,
        &script(1, 64, Source::Impulse(AT as u64), Source::Silence),
    );
    assert!((out[AT] - 0.0005).abs() < 1e-9 && (out[AT + 1] - 0.0005).abs() < 1e-9);
    assert!(out[AT - 1] == 0.0 && out[AT + 2].abs() < 1e-9);
}

#[test]
fn the_second_order_is_the_mean_of_three_inputs() {
    // The second-order form of a linear curve is (x + x' + x'') / 3: an impulse gives d / 3 three
    // times, centred on 1 frame after it.
    let shape = Waveshape::second_order(SecondOrderCurve::Softsign);
    assert_eq!(latency(shape, None), 1);
    let (instance, kind) = waveshaper_with_kind(shape, 1e-5, None);
    let out = samples(
        instance,
        kind,
        &script(1, 64, Source::Impulse(AT as u64), Source::Silence),
    );
    for k in 0..3 {
        assert!(
            (out[AT + k] - 1e-5 / 3.0).abs() < 1e-10,
            "{k}: {}",
            out[AT + k]
        );
    }
    assert!(out[AT - 1] == 0.0 && out[AT + 3].abs() < 1e-10);
}

#[test]
fn the_antialiasing_order_and_the_oversampler_add_their_latencies() {
    let first = Waveshape::new(Curve::Tanh).with_first_order_antialiasing();
    // At twice the rate a half frame is a quarter of one, which rounds to none.
    assert_eq!(latency(first, Some(OversamplingFactor::X2)), 65);
    let second = Waveshape::second_order(SecondOrderCurve::Softsign);
    // Two half frames at twice the rate is one frame, rounded to the nearest.
    assert_eq!(latency(second, Some(OversamplingFactor::X2)), 66);
}

/// The amplitudes, relative to the fundamental, of the components a sine of `f0` cycles per frame
/// through tanh at `drive` has at the frequencies its harmonics fold back to (below the Nyquist
/// frequency, away from the harmonics that stay), in the last 2000 of 20 blocks of 480 frames.
fn aliases(f0: f64, drive: f64, factor: Option<OversamplingFactor>) -> Vec<f64> {
    let (instance, kind) = waveshaper_with_kind(Waveshape::new(Curve::Tanh), drive, factor);
    let out = samples(
        instance,
        kind,
        &script(20, 480, Source::Sine(f0), Source::Silence),
    );
    let fundamental = amplitude(&out, f0, 2_000);
    let mut folded = Vec::new();
    for k in (5..=25).step_by(2) {
        let cycles = k as f64 * f0;
        let image = (cycles - cycles.round()).abs();
        // A harmonic that is below the Nyquist frequency stays; the aliases are the folded ones.
        if cycles > 0.5
            && !folded
                .iter()
                .any(|&(f, _): &(f64, f64)| (f - image).abs() < 1e-9)
        {
            folded.push((image, amplitude(&out, image, 2_000) / fundamental));
        }
    }
    folded.into_iter().map(|(_, level)| level).collect()
}

#[test]
fn oversampling_keeps_the_aliasing_of_a_driven_sine_below_a_stated_level() {
    // 0.113 cycles a frame (5.4 kHz) through tanh at drive 8: odd harmonics at 0.339, 0.565 (which
    // folds to 0.435), 0.791 (0.209) and on. Each bin of the aliases is a whole number of cycles in
    // the window of 2000 frames.
    let f0 = 0.113;
    let worst = |factor| aliases(f0, 8.0, factor).into_iter().fold(0.0, f64::max);
    // Without oversampling the strongest alias is 15 dB under the fundamental.
    assert!(worst(None) > 0.1, "{}", worst(None));
    // Twice the rate keeps every alias under -30 dB, four and eight times under -100 dB.
    assert!(worst(Some(OversamplingFactor::X2)) < 0.03);
    assert!(worst(Some(OversamplingFactor::X4)) < 1e-5);
    assert!(worst(Some(OversamplingFactor::X8)) < 1e-5);
}
