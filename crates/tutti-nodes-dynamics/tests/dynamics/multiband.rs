//! The multiband compressor: the bands' static curves at stated levels, the splits, the control
//! inputs and the idle rule.

use crate::support::{
    BLOCK, amplitude, blocks, db, every_check, honest, idle_of, idle_script, near, played_unwired,
    widths_agree,
};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_dynamics::{
    CompressorCurve, DynamicsControls, GAIN_RAMP, Multiband as Dsp,
    MultibandControls as DspControls,
};
use tutti_dsp_recursive_design::CrossoverDesign;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, Step};
use tutti_nodes_dynamics::{Multiband, MultibandControls};
use tutti_units::{Ballistics, CompressionRatio, Db, Hz, SampleRate, Samples, Seconds, Tail};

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
fn steady_peak(node: impl Node<f64> + 'static, shape: Shape, step: Step) -> f64 {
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
        let peak = steady_peak(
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
        let peak = steady_peak(node, THREE, step);
        near(peak, want, bound, &format!("the makeup of band {band}"));
        for other in (0..3).filter(|&other| other != band) {
            let (node, controls) = three::<f64>();
            controls.bands[other].makeup.store(Db::new(6.0));
            let peak = steady_peak(node, THREE, step);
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
    let peak = steady_peak(node, THREE, step);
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
        steady_peak(node, THREE, step)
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
fn a_split_below_the_one_before_it_is_read_just_above_it() {
    // The splits are 100 Hz and 50 Hz: the second reads just above the first, so the middle band is
    // empty and a sine of 1 kHz is in the top band alone. With the middle band 20 dB down it
    // passes at amplitude 1; with the second split kept at 10 kHz it would be in the middle band
    // and come out at a tenth.
    let (node, controls) = three::<f64>();
    controls.splits[1].store(Hz::new(50.0));
    controls.bands[1].makeup.store(Db::new(-20.0));
    let peak = steady_peak(node, THREE, Step::new(480, KILOHERTZ, Source::Silence));
    near(peak, 1.0, 2e-3, "the sine in the top band");
}

#[test]
fn a_split_past_the_top_is_read_just_under_it() {
    // The only split is a cell of 30 kHz: it reads at 0.499 of the rate (23952 Hz), so a sine of
    // 1 kHz is in the low band and 20 dB down there.
    let (node, controls) = Multiband::<f64>::new(ChannelMap::MONO, &[Hz::new(1_000.0)]);
    for band in &controls.bands {
        band.ratio.store(CompressionRatio::new(1.0).unwrap());
    }
    controls.bands[0].makeup.store(Db::new(-20.0));
    controls.splits[0].store(Hz::new(30_000.0));
    let peak = steady_peak(node, TWO, Step::new(480, KILOHERTZ, Source::Silence));
    near(peak, 0.1, 2e-3, "the sine in the low band");
}

#[test]
fn a_count_of_splits_the_crossover_cannot_make_is_refused_when_the_node_is_prepared() {
    let refused = |splits: &[Hz]| {
        let (mut node, _) = Multiband::<f32>::new(ChannelMap::MONO, splits);
        node.prepare(&RenderConfig::default()).is_err()
    };
    assert!(refused(&[]));
    let six: Vec<Hz> = (1..=6).map(|n| Hz::new(1_000.0 * f64::from(n))).collect();
    assert!(refused(&six));
    assert!(!refused(&six[..5]));
    // Splits in any order and anywhere are moved into range, not refused.
    assert!(!refused(&[Hz::new(100.0); 2]));
    assert!(!refused(&[Hz::new(1_000.0), Hz::new(100.0)]));
    assert!(!refused(&[Hz::new(30_000.0)]));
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
fn the_multiband_is_skipped_once_its_crossover_and_gains_have_rung_out() {
    // The default bands compress at 4:1 with a release of 100 ms, so the gains rest after the
    // release's tail, and the crossover rings out before that. Honouring the reports gives the
    // bits of dropping them, with the splits and the ratios moved in the middle of a silence.
    let skipped = honest(
        || {
            let (node, controls) =
                Multiband::<f32>::new(ChannelMap::MONO, &[Hz::new(100.0), Hz::new(10_000.0)]);
            Instance::new(node).with_tweak_at(25600, move || {
                controls.splits[0].store(Hz::new(300.0));
                controls.bands[1].threshold.store(Db::new(-30.0));
                controls.bands[2].makeup.store(Db::new(3.0));
            })
        },
        THREE,
        &idle_script(1, 2_500, 0.5),
    );
    assert!(skipped > 500, "{skipped} blocks skipped");
}

#[test]
fn a_multiband_with_makeup_reports_idle_when_the_dsps_tail_has_run() {
    // The dsp follows each band past the floor by the count of bands and the most makeup, so the
    // figure with 24 dB of makeup is longer than the crossover's to the floor alone.
    let silent = 2_000;
    let (node, controls) = three::<f64>();
    controls.bands[1].makeup.store(Db::new(24.0));
    let (skipped, reported) = idle_of(
        node,
        THREE,
        &blocks(silent, Step::new(BLOCK, Source::Silence, Source::Silence)),
    );

    let design =
        CrossoverDesign::clamped(Hz::new(100.0), &[Hz::new(10_000.0)], SampleRate::HZ_48000);
    let mut settings = DspControls::new(design);
    for (band, cells) in settings.bands.iter_mut().zip(&controls.bands) {
        let curve =
            CompressorCurve::clamped(cells.threshold.load(), Some(cells.ratio.load()), Db::UNITY);
        band.compressor = DynamicsControls::new(curve);
        band.compressor.times = Ballistics::new(cells.attack.load(), cells.release.load()).unwrap();
        band.compressor.makeup = cells.makeup.load();
    }
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        design,
        GAIN_RAMP.to_samples_ceil(SampleRate::HZ_48000),
        Samples::new(16),
    )
    .unwrap();
    dsp.retarget(&settings).unwrap();
    dsp.jump_to_target();
    let Tail::Finite(tail) = dsp.tail(Db::new(-120.0)) else {
        panic!("the multiband's tail is not finite");
    };
    let tail = tail.get().div_ceil(BLOCK);
    assert!(tail < silent, "the tail is {tail} blocks");
    assert_eq!(reported, 1, "one call reports");
    assert_eq!(skipped, silent - tail);
}

#[test]
fn a_multiband_never_reports_idle_while_a_signal_or_control_input_has_sound() {
    let (node, _) = three::<f64>();
    let loud = vec![Step::new(BLOCK, Source::Noise(0.5), Source::Silence); 2_600];
    assert_eq!(idle_of(node, THREE, &loud), (0, 0));
    let (node, _) = three::<f64>();
    let controls = vec![Step::new(BLOCK, Source::Silence, Source::Noise(0.5)); 2_600];
    assert_eq!(idle_of(node, THREE, &controls), (0, 0));
}

/// A multiband of three bands whose middle band compresses a 1 kHz sine of amplitude 1 at 8:1, and
/// whose cells `tweak` writes at frame `at`.
fn compressed_middle(
    at: Option<u64>,
    tweak: impl Fn(&MultibandControls) + Send + 'static,
) -> Vec<f64> {
    let (node, controls) = three::<f64>();
    controls.bands[1]
        .ratio
        .store(CompressionRatio::new(8.0).unwrap());
    let instance = match at {
        Some(frame) => Instance::new(node).with_tweak_at(frame, move || tweak(&controls)),
        None => Instance::new(node),
    };
    let step = Step::new(480, KILOHERTZ, Source::Silence);
    tutti_nodes_contract::played_unwired(instance, THREE, &blocks(20, step))
}

/// The first frame at which `a` and `b` differ.
fn first_difference(a: &[f64], b: &[f64]) -> Option<usize> {
    a.iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits())
}

#[test]
fn a_bypass_written_inside_a_stretch_changes_the_output_from_the_next_grid_point() {
    // The write lands at frame 100, inside the stretch 96 to 112: the output is the bits of the
    // unwritten render up to frame 112, the next multiple of 16, and differs from there. The
    // bypassed band is out of the compression, so the bands sum to an all-pass again.
    let before = compressed_middle(None, |_| {});
    let after = compressed_middle(Some(100), |controls| controls.bands[1].bypass.store(true));
    let first = first_difference(&before, &after).unwrap();
    assert!((112..128).contains(&first), "first difference at {first}");
    let peak = |out: &[f64]| {
        out[out.len() - 480..]
            .iter()
            .fold(0.0, |p, x| f64::max(p, x.abs()))
    };
    assert!(peak(&before) < 0.5, "{}", peak(&before));
    near(peak(&after), 1.0, 2e-3, "the bypassed band passes as it is");
}

#[test]
fn a_solo_written_inside_a_stretch_changes_the_output_from_the_next_grid_point() {
    // With the low band alone in the output, a 1 kHz sine (a decade over its 100 Hz split, so
    // 80 dB down in the low band of a fourth-order crossover) is nearly gone.
    let before = compressed_middle(None, |_| {});
    let after = compressed_middle(Some(100), |controls| controls.bands[0].solo.store(true));
    let first = first_difference(&before, &after).unwrap();
    assert!((112..128).contains(&first), "first difference at {first}");
    let peak = |out: &[f64]| {
        out[out.len() - 480..]
            .iter()
            .fold(0.0, |p, x| f64::max(p, x.abs()))
    };
    assert!(peak(&after) < 1e-3, "{}", peak(&after));
    // Soloing the band that holds the sine leaves it alone: only the soloed band is heard, and the
    // other bands hold none of it.
    let middle = compressed_middle(Some(100), |controls| controls.bands[1].solo.store(true));
    near(peak(&middle), peak(&before), 5e-3, "the middle band alone");
}

#[test]
fn a_bypass_and_a_solo_written_while_the_multiband_is_skipped_are_heard_from_the_first_call_after_it()
 {
    // The writes land in the middle of the silence, after the multiband has reported idle. Honouring
    // the reports gives the bits of dropping them, and the first sound that follows is the soloed
    // band's alone from its first frame: a 1 kHz sine, which the low band holds 80 dB down, is gone
    // at once, where a solo that ramped in after the call began would let it through.
    let sound = |n| vec![Step::new(BLOCK, KILOHERTZ, Source::Silence); n];
    let silence = |n| vec![Step::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut script = sound(3);
    script.extend(silence(2_500));
    script.extend(sound(3));
    let make = |write: bool| {
        move || {
            let (node, controls) =
                Multiband::<f32>::new(ChannelMap::MONO, &[Hz::new(100.0), Hz::new(10_000.0)]);
            let instance = Instance::new(node);
            if write {
                instance.with_tweak_at(96_000, move || {
                    controls.bands[0].solo.store(true);
                    controls.bands[2].bypass.store(true);
                })
            } else {
                instance
            }
        }
    };
    let skipped = honest(make(true), THREE, &script);
    assert!(skipped > 500, "{skipped} blocks skipped");
    let first_block = |write| {
        let out = tutti_nodes_contract::played(make(write)(), THREE, &script);
        out[out.len() - 3 * BLOCK..out.len() - 2 * BLOCK]
            .iter()
            .fold(0.0, |peak: f64, y| peak.max(y.abs()))
    };
    assert!(first_block(false) > 0.1, "{}", first_block(false));
    assert!(first_block(true) < 1e-3, "{}", first_block(true));
}
