//! The multiband compressor: the bands' static curves at stated levels, the splits, the control
//! inputs and the idle rule.

use crate::support::{
    BLOCK, amplitude, bits, blocks, db, every_check, idle_of, near, played, played_unwired,
    widths_agree,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, Step};
use tutti_nodes_dynamics::{Multiband, MultibandControls};
use tutti_units::{CompressionRatio, Db, Hz, Seconds};

/// Three bands: two splits and fifteen band controls.
const THREE: Shape = Shape {
    signals: 1,
    controls: 17,
};
/// Two bands: one split and ten band controls.
const TWO: Shape = Shape {
    signals: 1,
    controls: 11,
};

/// A sine of amplitude 1 at 1 kHz at the rate of the tests.
const KILOHERTZ: Source = Source::Sine(1_000.0 / 48_000.0);

/// A mono multiband compressor of three bands split at 100 Hz and 10 kHz, every band at a ratio of
/// 1 (no reduction), no makeup, an attack of 1 ms and a release of 10 ms, and its cells.
fn three<F: Float>() -> (Multiband<F>, MultibandControls) {
    let (node, controls) = Multiband::new(ChannelMap::MONO, &[Hz::new(100.0), Hz::new(10_000.0)]);
    for band in &controls.bands {
        band.ratio.store(CompressionRatio::new(1.0).unwrap());
        band.attack.store(Seconds::new(0.001));
        band.release.store(Seconds::new(0.01));
    }
    (node, controls)
}

fn moving<F: Float>(map: ChannelMap, splits: &[Hz]) -> Instance<F> {
    let (node, controls) = Multiband::<F>::new(map, splits);
    Instance::new(node).with_tweak(move |block| {
        for (index, split) in controls.splits.iter().enumerate() {
            let at = [200.0, 3_000.0, 9_000.0][index] * (1.0 + 0.25 * (block % 3) as f64);
            split.store(Hz::new(at));
        }
        for (index, band) in controls.bands.iter().enumerate() {
            let n = block + index;
            band.threshold.store(Db::new(-6.0 * (1 + n % 5) as f64));
            band.ratio
                .store(CompressionRatio::new(1.0 + (n % 4) as f64).unwrap());
            band.attack.store(Seconds::new(0.001 * (1 + n % 3) as f64));
            band.release.store(Seconds::new(0.001 * (1 + n % 5) as f64));
            band.makeup.store(Db::new((n % 4) as f64));
        }
    })
}

#[test]
fn the_multiband_passes_the_checks() {
    every_check::<f32>(
        || moving(ChannelMap::MONO, &[Hz::new(200.0), Hz::new(3_000.0)]),
        THREE,
    );
    every_check::<f64>(|| moving(ChannelMap::STEREO, &[Hz::new(500.0)]), TWO);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    widths_agree(
        || moving::<f32>(ChannelMap::STEREO, &[Hz::new(200.0), Hz::new(3_000.0)]),
        || moving::<f64>(ChannelMap::STEREO, &[Hz::new(200.0), Hz::new(3_000.0)]),
        THREE,
        1e-3,
    );
}

/// The peak of the last 480 frames of `node` over 100 blocks of 480 frames of `step`.
fn settled_peak(node: impl Node<f64> + 'static, shape: Shape, step: Step) -> f64 {
    let out = played_unwired(node, shape, &blocks(100, step));
    out[out.len() - 480..]
        .iter()
        .fold(0.0, |peak, x: &f64| peak.max(x.abs()))
}

#[test]
fn bands_with_no_reduction_and_no_makeup_sum_to_an_all_pass() {
    // The bands of a Linkwitz-Riley crossover sum to an all-pass: the same magnitude at every
    // frequency, so a sine of amplitude 1 comes out with amplitude 1.
    for source in [
        KILOHERTZ,
        Source::Sine(0.45),
        Source::Sine(100.0 / 48_000.0),
    ] {
        let peak = settled_peak(
            three::<f64>().0,
            THREE,
            Step::new(480, source, Source::Silence),
        );
        near(peak, 1.0, 2e-3, "an all-pass");
    }
}

#[test]
fn the_low_band_compresses_a_constant_by_the_static_curve() {
    // A constant 0.5 is -6.02 dB, in the low band alone: 11.98 dB over the threshold of -18 dB, cut by
    // 8.98 dB at 4:1.
    let (node, controls) = three::<f64>();
    controls.bands[0]
        .ratio
        .store(CompressionRatio::new(4.0).unwrap());
    let step = Step::new(480, Source::Constant(0.5), Source::Silence);
    let out = played_unwired(node, THREE, &blocks(100, step));
    let want = 0.5 * amplitude(-(db(0.5) + 18.0) * 0.75);
    near(*out.last().unwrap(), want, 1e-9, "the low band's curve");
}

#[test]
fn a_makeup_moves_only_its_own_band() {
    // 6 dB of makeup on the band that holds the signal multiplies it by 1.995; on the others the band
    // holds nothing of it.
    let gain = amplitude(6.0);
    let cases = [
        (0, Source::Constant(0.5), 0.5 * gain, 1e-9),
        (1, KILOHERTZ, gain, 0.005 * gain),
        (2, Source::Sine(0.45), gain, 0.005 * gain),
    ];
    for (band, source, want, bound) in cases {
        let (node, controls) = three::<f64>();
        controls.bands[band].makeup.store(Db::new(6.0));
        let step = Step::new(480, source, Source::Silence);
        let peak = settled_peak(node, THREE, step);
        near(peak, want, bound, &format!("the makeup of band {band}"));
        for other in (0..3).filter(|&other| other != band) {
            let (node, controls) = three::<f64>();
            controls.bands[other].makeup.store(Db::new(6.0));
            let peak = settled_peak(node, THREE, step);
            near(
                peak,
                want / gain,
                0.005 * want,
                &format!("the makeup of band {other}"),
            );
        }
    }
}

#[test]
fn a_split_input_of_plus_four_octaves_moves_the_first_split_from_100_hz_to_1600_hz() {
    // The 1 kHz sine, 0.625 of the way to 1.6 kHz, has the low band at 1 / (1 + 0.625^4) = 0.8676 and the
    // middle band at 0.1324 of it, in phase; the middle band has 6 dB of makeup.
    let (node, controls) = three::<f64>();
    controls.bands[1].makeup.store(Db::new(6.0));
    let step = Step::new(480, KILOHERTZ, Source::Silence).with_control(0, Source::Constant(4.0));
    let peak = settled_peak(node, THREE, step);
    let m = 0.625f64.powi(4);
    let want = 1.0 / (1.0 + m) + m / (1.0 + m) * amplitude(6.0);
    near(peak, want, 0.005 * want, "the sum of the bands at 1.6 kHz");
}

#[test]
fn a_threshold_input_moves_the_threshold_of_its_band_in_db() {
    // The low band's threshold of -18 dB with an input of +6 dB is -12 dB: 5.98 dB over it, cut by
    // 4.48 dB at 4:1. The input is on band 0's threshold, after the two splits.
    let (node, controls) = three::<f64>();
    controls.bands[0]
        .ratio
        .store(CompressionRatio::new(4.0).unwrap());
    let step = Step::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(2, Source::Constant(6.0));
    let out = played_unwired(node, THREE, &blocks(100, step));
    let want = 0.5 * amplitude(-(db(0.5) + 12.0) * 0.75);
    near(*out.last().unwrap(), want, 1e-9, "a threshold of -12 dB");
}

#[test]
fn a_threshold_input_of_a_later_band_moves_that_band_and_no_other() {
    // The 1 kHz sine is in the middle band, at 8:1 and -18 dB: 18 dB over, a cut of 15.75 dB at its
    // peak. An input of +30 dB on that band's threshold (the eighth control) lifts the threshold over
    // the sine: the bands sum to an all-pass again.
    let compressed = |input: f64| {
        let (node, controls) = three::<f64>();
        controls.bands[1]
            .ratio
            .store(CompressionRatio::new(8.0).unwrap());
        let step =
            Step::new(480, KILOHERTZ, Source::Silence).with_control(7, Source::Constant(input));
        settled_peak(node, THREE, step)
    };
    assert!(compressed(0.0) < 0.5, "{}", compressed(0.0));
    near(
        compressed(30.0),
        1.0,
        2e-3,
        "the middle band over its threshold",
    );
}

#[test]
fn a_ratio_input_of_plus_two_octaves_makes_four_to_one_of_one_to_one_on_its_band_only() {
    // The ratio input of band 0 is the control after its threshold. An input of +2 octaves takes 1:1 to
    // 4:1.
    let step = Step::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(3, Source::Constant(2.0));
    let out = played_unwired(three::<f64>().0, THREE, &blocks(100, step));
    let want = 0.5 * amplitude(-(db(0.5) + 18.0) * 0.75);
    near(*out.last().unwrap(), want, 1e-9, "4:1 on the low band");
}

#[test]
fn splits_that_do_not_increase_leave_the_crossover_where_it_was() {
    let step = Step::new(480, KILOHERTZ, Source::Silence);
    let want = played(three::<f64>().0, THREE, &blocks(10, step));
    let (node, controls) = three::<f64>();
    controls.splits[1].store(Hz::new(50.0));
    let got = played(node, THREE, &blocks(10, step));
    assert_eq!(bits(&got), bits(&want));
}

#[test]
fn splits_the_crossover_cannot_take_are_refused_when_the_node_is_prepared() {
    let refused = |splits: &[Hz]| {
        let (mut node, _) = Multiband::<f32>::new(ChannelMap::MONO, splits);
        node.prepare(&RenderConfig::default()).is_err()
    };
    assert!(refused(&[]));
    assert!(refused(&[Hz::new(100.0); 2]));
    assert!(refused(&[Hz::new(1_000.0), Hz::new(100.0)]));
    assert!(refused(&[Hz::new(30_000.0)]));
    let six: Vec<Hz> = (1..=6).map(|n| Hz::new(1_000.0 * f64::from(n))).collect();
    assert!(refused(&six));
    assert!(!refused(&six[..5]));
}

#[test]
fn the_ports_are_the_signal_the_splits_the_band_controls_then_the_output() {
    let (mut node, controls) =
        Multiband::<f32>::new(ChannelMap::STEREO, &[Hz::new(200.0), Hz::new(2_000.0)]);
    assert_eq!((controls.splits.len(), controls.bands.len()), (2, 3));
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    let mut want = vec![ChannelMap::MONO; 18];
    want[0] = ChannelMap::STEREO;
    assert_eq!(maps, want);
    assert_eq!(declaration.audio_outputs().len(), 1);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn the_multiband_never_reports_idle() {
    let mut script = vec![Step::new(BLOCK, Source::Noise(0.5), Source::Silence); 4];
    script.extend(vec![
        Step::new(BLOCK, Source::Silence, Source::Silence);
        3_000
    ]);
    assert_eq!(idle_of(three::<f64>().0, THREE, &script), (0, 0));
}
