//! The multiband compressor: the bands' static curves at stated levels, the splits, the control
//! inputs and the idle rule.

use crate::support::{
    BLOCK, amplitude, assert_near, assert_widths_agree, blocks, driven_is_the_same_at_every_cut,
    every_check, first_frame_acted_on, honest_idle_skips, idle_of, idle_script,
    input_is_the_moved_cell, played_unwired, to_decibels, written_as_the_tail_runs_out,
    zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_dynamics::{
    CompressorCurve, DynamicsControls, DynamicsSignals, GAIN_RAMP, Multiband as Dsp,
    MultibandControls as DspControls, MultibandSignals,
};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_recursive_design::CrossoverDesign;
use tutti_graph_contract::{InputBlock, Instance, Shape, Source, first_call_equals_silence_before};
use tutti_graph_controls::control_label;
use tutti_graph_node::testing::{NodeRig, prepare_alone};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::assert_same_after;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_dynamics::{BandControls, Multiband, MultibandControls};
use tutti_param::{Controls, NamedParam};
use tutti_units::{Ballistics, CompressionRatio, Db, Hz, SampleRate, Samples, Seconds, Tail};

/// Three bands: two splits and fifteen band controls.
const THREE: Shape = Shape::new(1, 17);
/// Two bands: one split and ten band controls.
const TWO: Shape = Shape::new(1, 11);

/// A sine of amplitude 1 at 1 kHz at the rate of the tests.
const KILOHERTZ: Source = Source::Sine(1_000.0 / 48_000.0);

/// A mono multiband compressor of three bands split at 100 Hz and 10 kHz, every band at a ratio of
/// 1 (no reduction), no makeup, an attack of 1 ms and a release of 10 ms, and its cells.
fn three_band<F: Float>() -> (Multiband<F>, MultibandControls) {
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
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO, &[Hz::new(200.0), Hz::new(3_000.0)]),
        || moving::<f64>(ChannelMap::STEREO, &[Hz::new(200.0), Hz::new(3_000.0)]),
        THREE,
        1e-3,
    );
}

/// The peak of the last 480 frames of `node` over 100 blocks of 480 frames of `step`.
fn steady_peak(node: impl Node<f64> + 'static, shape: Shape, step: InputBlock) -> f64 {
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
            three_band::<f64>().0,
            THREE,
            InputBlock::new(480, source, Source::Silence),
        );
        assert_near(peak, 1.0, 2e-3, "an all-pass");
    }
}

#[test]
fn the_low_band_compresses_a_constant_by_the_static_curve() {
    // A constant 0.5 is -6.02 dB, in the low band alone: 11.98 dB over the threshold of -18 dB, cut by
    // 8.98 dB at 4:1.
    let (node, controls) = three_band::<f64>();
    controls.bands[0]
        .ratio
        .store(CompressionRatio::new(4.0).unwrap());
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence);
    let out = played_unwired(node, THREE, &blocks(100, step));
    let want = 0.5 * amplitude(-(to_decibels(0.5) + 18.0) * 0.75);
    assert_near(*out.last().unwrap(), want, 1e-9, "the low band's curve");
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
        let (node, controls) = three_band::<f64>();
        controls.bands[band].makeup.store(Db::new(6.0));
        let step = InputBlock::new(480, source, Source::Silence);
        let peak = steady_peak(node, THREE, step);
        assert_near(peak, want, bound, &format!("the makeup of band {band}"));
        for other in (0..3).filter(|&other| other != band) {
            let (node, controls) = three_band::<f64>();
            controls.bands[other].makeup.store(Db::new(6.0));
            let peak = steady_peak(node, THREE, step);
            assert_near(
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
    let (node, controls) = three_band::<f64>();
    controls.bands[1].makeup.store(Db::new(6.0));
    let step =
        InputBlock::new(480, KILOHERTZ, Source::Silence).with_control(0, Source::Constant(4.0));
    let peak = steady_peak(node, THREE, step);
    let m = 0.625f64.powi(4);
    let want = 1.0 / (1.0 + m) + m / (1.0 + m) * amplitude(6.0);
    assert_near(peak, want, 0.005 * want, "the sum of the bands at 1.6 kHz");
}

#[test]
fn a_threshold_input_moves_the_threshold_of_its_band_in_db() {
    // The low band's threshold of -18 dB with an input of +6 dB is -12 dB: 5.98 dB over it, cut by
    // 4.48 dB at 4:1. The input is on band 0's threshold, after the two splits.
    let (node, controls) = three_band::<f64>();
    controls.bands[0]
        .ratio
        .store(CompressionRatio::new(4.0).unwrap());
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(2, Source::Constant(6.0));
    let out = played_unwired(node, THREE, &blocks(100, step));
    let want = 0.5 * amplitude(-(to_decibels(0.5) + 12.0) * 0.75);
    assert_near(*out.last().unwrap(), want, 1e-9, "a threshold of -12 dB");
}

#[test]
fn a_threshold_input_of_a_later_band_moves_that_band_and_no_other() {
    // The 1 kHz sine is in the middle band, at 8:1 and -18 dB: 18 dB over, a cut of 15.75 dB at its
    // peak. An input of +30 dB on that band's threshold (the eighth control) lifts the threshold over
    // the sine: the bands sum to an all-pass again.
    let compressed = |input: f64| {
        let (node, controls) = three_band::<f64>();
        controls.bands[1]
            .ratio
            .store(CompressionRatio::new(8.0).unwrap());
        let step = InputBlock::new(480, KILOHERTZ, Source::Silence)
            .with_control(7, Source::Constant(input));
        steady_peak(node, THREE, step)
    };
    assert!(compressed(0.0) < 0.5, "{}", compressed(0.0));
    assert_near(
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
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(3, Source::Constant(2.0));
    let out = played_unwired(three_band::<f64>().0, THREE, &blocks(100, step));
    let want = 0.5 * amplitude(-(to_decibels(0.5) + 18.0) * 0.75);
    assert_near(*out.last().unwrap(), want, 1e-9, "4:1 on the low band");
}

#[test]
fn a_split_below_the_one_before_it_is_read_just_above_it() {
    // The splits are 100 Hz and 50 Hz: the second reads just above the first, so the middle band is
    // empty and a sine of 1 kHz is in the top band alone. With the middle band 20 dB down it
    // passes at amplitude 1; with the second split kept at 10 kHz it would be in the middle band
    // and come out at a tenth.
    let (node, controls) = three_band::<f64>();
    controls.splits[1].store(Hz::new(50.0));
    controls.bands[1].makeup.store(Db::new(-20.0));
    let peak = steady_peak(
        node,
        THREE,
        InputBlock::new(480, KILOHERTZ, Source::Silence),
    );
    assert_near(peak, 1.0, 2e-3, "the sine in the top band");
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
    let peak = steady_peak(node, TWO, InputBlock::new(480, KILOHERTZ, Source::Silence));
    assert_near(peak, 0.1, 2e-3, "the sine in the low band");
}

#[test]
fn a_count_of_splits_the_crossover_cannot_make_is_refused_when_the_node_is_prepared() {
    let refused = |splits: &[Hz]| {
        let (mut node, _) = Multiband::<f32>::new(ChannelMap::MONO, splits);
        prepare_alone(&mut node, &RenderConfig::default()).is_err()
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
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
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
    let skipped = honest_idle_skips(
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
    let quiet = blocks(
        silent,
        InputBlock::new(BLOCK, Source::Silence, Source::Silence),
    );
    let (node, controls) = three_band::<f64>();
    controls.bands[1].makeup.store(Db::new(24.0));
    // One that has heard nothing is at rest, and reports in its first block.
    let (never, makeup) = three_band::<f64>();
    makeup.bands[1].makeup.store(Db::new(24.0));
    assert_eq!(idle_of(never, THREE, &quiet), (silent - 1, 1));
    let mut script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence)];
    script.extend(quiet);
    let (skipped, reported) = idle_of(node, THREE, &script);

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
    let (node, _) = three_band::<f64>();
    let loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 2_600];
    assert_eq!(idle_of(node, THREE, &loud), (0, 0));
    let (node, _) = three_band::<f64>();
    let controls = vec![InputBlock::new(BLOCK, Source::Silence, Source::Noise(0.5)); 2_600];
    assert_eq!(idle_of(node, THREE, &controls), (0, 0));
}

/// A multiband of three bands whose middle band compresses a 1 kHz sine of amplitude 1 at 8:1, and
/// whose cells `tweak` writes at frame `written_at`.
fn compressed_middle(
    written_at: Option<u64>,
    tweak: impl Fn(&MultibandControls) + Send + 'static,
) -> Vec<f64> {
    let (node, controls) = three_band::<f64>();
    controls.bands[1]
        .ratio
        .store(CompressionRatio::new(8.0).unwrap());
    let instance = match written_at {
        Some(frame) => Instance::new(node).with_tweak_at(frame, move || tweak(&controls)),
        None => Instance::new(node),
    };
    let step = InputBlock::new(480, KILOHERTZ, Source::Silence);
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
    assert_near(peak(&after), 1.0, 2e-3, "the bypassed band passes as it is");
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
    assert_near(peak(&middle), peak(&before), 5e-3, "the middle band alone");
}

#[test]
fn a_bypass_and_a_solo_written_while_the_multiband_is_skipped_are_heard_from_the_first_call_after_it()
 {
    // The writes land in the middle of the silence, after the multiband has reported idle. Honouring
    // the reports gives the bits of dropping them, and the first sound that follows is the soloed
    // band's alone from its first frame: a 1 kHz sine, which the low band holds 80 dB down, is gone
    // at once, where a solo that ramped in after the call began would let it through.
    let sound = |n| vec![InputBlock::new(BLOCK, KILOHERTZ, Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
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
    let skipped = honest_idle_skips(make(true), THREE, &script);
    assert!(skipped > 500, "{skipped} blocks skipped");
    // Read off renders that skip the node, which it is before the writes at block 1500.
    let before = render_honouring_idle(
        make(true)(),
        THREE,
        RenderConfig::default(),
        &script[..1_500],
    );
    assert!(before.skipped > 0, "not skipped before the writes");
    let first_block = |write| {
        let rendered =
            render_honouring_idle(make(write)(), THREE, RenderConfig::default(), &script);
        let out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
        out[out.len() - 3 * BLOCK..out.len() - 2 * BLOCK]
            .iter()
            .fold(0.0, |peak: f64, y| peak.max(y.abs()))
    };
    assert!(first_block(false) > 0.1, "{}", first_block(false));
    assert!(first_block(true) < 1e-3, "{}", first_block(true));
}

/// The multiband of [`three_band`] whose low band compresses at 4:1 over -18 dB with an attack of
/// `attack` seconds, and its cells.
fn low_band<F: Float>(attack: f64) -> (Multiband<F>, MultibandControls) {
    let (node, controls) = three_band::<F>();
    controls.bands[0]
        .ratio
        .store(CompressionRatio::new(4.0).unwrap());
    controls.bands[0].attack.store(Seconds::new(attack));
    (node, controls)
}

fn slow_low_band<F: Float>() -> Instance<F> {
    Instance::new(low_band::<F>(0.1).0)
}

/// A constant 0.5 for `first` frames, then silence for `second`: the low band is cut, then its
/// gain eases back while the crossover rings.
fn low_then_silence(first: usize, second: usize) -> Vec<InputBlock> {
    vec![
        InputBlock::new(first, Source::Constant(0.5), Source::Silence),
        InputBlock::new(second, Source::Constant(0.0), Source::Silence),
    ]
}

#[test]
fn a_band_control_input_is_added_to_its_cell_once() {
    let moved = |set: &dyn Fn(&BandControls)| {
        let (node, controls) = low_band::<f64>(0.1);
        set(&controls.bands[0]);
        Instance::new(node)
    };
    let attacking = [InputBlock::new(
        4_800,
        Source::Constant(0.5),
        Source::Silence,
    )];
    let easing = low_then_silence(4_800, 480);
    // The control inputs of the low band follow the two of the splits.
    let cases = [
        (
            moved(&|b| b.threshold.store(Db::new(-16.0))),
            &attacking[..],
            (2, 2.0),
        ),
        (
            moved(&|b| b.attack.store(Seconds::new(0.2))),
            &attacking[..],
            (4, 1.0),
        ),
        (
            moved(&|b| b.release.store(Seconds::new(0.02))),
            &easing[..],
            (5, 1.0),
        ),
        (
            moved(&|b| b.makeup.store(Db::new(6.0))),
            &attacking[..],
            (6, 6.0),
        ),
    ];
    for (moved, script, input) in cases {
        input_is_the_moved_cell(slow_low_band, moved, THREE, script, input);
    }
}

#[test]
fn a_band_control_input_acts_at_the_frame_it_moves() {
    // Each input of the low band steps by 1 at a frame inside a stretch of the grid: the band
    // attacks over the constant and eases back after it.
    let script = low_then_silence(4_800, 480);
    for (control, at) in [(2, 1_001), (4, 1_001), (5, 5_101), (6, 1_001)] {
        assert_eq!(
            first_frame_acted_on(
                slow_low_band::<f64>,
                THREE,
                &script,
                control,
                Source::Step(at as u64)
            ),
            Some(at),
            "input {control}"
        );
    }
}

#[test]
fn zero_and_non_finite_band_inputs_move_nothing() {
    zero_and_nan_inputs_move_nothing(slow_low_band::<f32>, THREE, Source::Noise(0.5));
}

#[test]
fn a_driven_multiband_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    driven_is_the_same_at_every_cut(slow_low_band::<f64>, THREE);
}

#[test]
fn a_driven_multiband_is_skipped_once_it_has_rung_out_and_its_reports_are_honest() {
    fn bands_driven() -> Instance<f64> {
        Instance::new(low_band::<f64>(0.001).0)
    }
    let step = |signal| InputBlock::new(BLOCK, signal, Source::Silence);
    let mut driven = step(Source::Noise(0.5));
    for control in 0..17 {
        driven = driven.with_control(control, Source::Noise(0.3));
    }
    let quiet = blocks(2_500, step(Source::Silence));
    let loud = blocks(8, driven);
    let script = [&loud[..], &quiet, &loud, &quiet, &loud].concat();
    assert!(honest_idle_skips(bands_driven, THREE, &script) > 500);
}

#[test]
fn a_split_input_acts_from_the_next_8th_frame() {
    // A step at frame 1009 is read first at frame 1016, the next multiple of the dsp's stride of 8
    // frames and no multiple of the grid's 16, and a pulse of one frame between two strides is never
    // read.
    let script = [InputBlock::new(2_048, Source::Noise(0.5), Source::Silence)];
    let from = |source| {
        first_frame_acted_on(
            || Instance::new(three_band::<f64>().0),
            THREE,
            &script,
            0,
            source,
        )
    };
    let at = from(Source::Step(1_009)).expect("the step is heard");
    assert!((1_016..1_024).contains(&at), "the input acts from {at}");
    assert_eq!(from(Source::Impulse(1_009)), None);
}

#[test]
fn a_split_cell_written_on_the_grid_ramps_as_the_dsp_multiband_retargeted_there_does() {
    let script = [InputBlock::new(512, KILOHERTZ, Source::Silence); 4];
    let (node, controls) = three_band::<f64>();
    let cells = controls.clone();
    let node = Instance::new(node).with_tweak_at(1_024, move || {
        cells.splits[0].store(Hz::new(2_000.0));
    });
    let written = tutti_nodes_contract::played(node, THREE, &script);
    let design =
        |low| CrossoverDesign::clamped(Hz::new(low), &[Hz::new(10_000.0)], SampleRate::HZ_48000);
    let settings = |low| {
        let mut settings = DspControls::new(design(low));
        for (band, cells) in settings.bands.iter_mut().zip(&controls.bands) {
            let curve = CompressorCurve::clamped(
                cells.threshold.load(),
                Some(cells.ratio.load()),
                Db::UNITY,
            );
            band.compressor = DynamicsControls::new(curve);
            band.compressor.times =
                Ballistics::new(cells.attack.load(), cells.release.load()).unwrap();
            band.compressor.makeup = cells.makeup.load();
        }
        settings
    };
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        design(100.0),
        GAIN_RAMP.to_samples_ceil(SampleRate::HZ_48000),
        Samples::new(16),
    )
    .unwrap();
    dsp.retarget(&settings(100.0)).unwrap();
    dsp.jump_to_target();
    let input: Vec<f64> = (0..2_048).map(|n| KILOHERTZ.sample_at(0, 0, n)).collect();
    let mut output = vec![0.0; 2_048];
    let zeros = vec![0.0; 2_048];
    for (range, low) in [(0..1_024, 100.0), (1_024..2_048, 2_000.0)] {
        dsp.retarget(&settings(low)).unwrap();
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[range.clone()],
        };
        let band = DynamicsSignals {
            threshold: still,
            makeup: still,
            attack: still,
            release: still,
        };
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut output[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        dsp.process(
            MultibandSignals {
                splits: [still; 5],
                bands: [band; 6],
            },
            &mut block,
        )
        .unwrap();
    }
    assert_eq!(written, output);
}

#[test]
fn honouring_the_reports_of_a_driven_multiband_in_blocks_of_17_frames_gives_the_same_bits() {
    let mut script = vec![InputBlock::new(17, Source::Noise(0.5), Source::Noise(0.3)); 40];
    script.extend(vec![
        InputBlock::new(17, Source::Silence, Source::Silence);
        6_000
    ]);
    script.extend(vec![
        InputBlock::new(
            17,
            Source::Noise(0.5),
            Source::Noise(0.3)
        );
        40
    ]);
    let skipped = honest_idle_skips(|| Instance::new(low_band::<f32>(0.001).0), THREE, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn a_multiband_first_called_late_plays_as_one_called_from_the_start() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(three_band::<f32>().0),
            THREE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

/// Two bands split at 1 kHz with no reduction, times of 2 ms and `makeup` on the low band: `write`,
/// made in the block whose call first reports, is heard from a node skipped there as from one never
/// skipped. The clear leaves the skipped node the crossover's state at zero, where the other still
/// has what is left of its ring, under the floor the tail is measured to.
fn a_write_as_the_multiband_tail_runs_out_is_heard(makeup: Db, write: fn(&MultibandControls)) {
    let (skipped, called) = written_as_the_tail_runs_out(
        || {
            let (node, controls) = Multiband::<f64>::new(ChannelMap::MONO, &[Hz::new(1_000.0)]);
            for band in &controls.bands {
                band.ratio.store(CompressionRatio::new(1.0).unwrap());
                band.attack.store(Seconds::new(0.002));
                band.release.store(Seconds::new(0.002));
            }
            controls.bands[0].makeup.store(makeup);
            (Instance::new(node), move || write(&controls))
        },
        TWO,
    );
    assert_same_after(&skipped, &called, 0, 1e-5, "skipped against never skipped");
}

#[test]
fn a_band_makeup_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped() {
    a_write_as_the_multiband_tail_runs_out_is_heard(Db::UNITY, |controls| {
        controls.bands[0].makeup.store(Db::new(12.0));
    });
}

#[test]
fn a_bypass_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped() {
    // The band has a makeup, which the bypass takes out.
    a_write_as_the_multiband_tail_runs_out_is_heard(Db::new(12.0), |controls| {
        controls.bands[0].bypass.store(true);
    });
}

#[test]
fn a_solo_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped() {
    a_write_as_the_multiband_tail_runs_out_is_heard(Db::UNITY, |controls| {
        controls.bands[0].solo.store(true);
    });
}

#[test]
fn a_split_written_as_the_tail_runs_out_is_ramped_before_the_multiband_is_skipped() {
    a_write_as_the_multiband_tail_runs_out_is_heard(Db::UNITY, |controls| {
        controls.splits[0].store(Hz::new(5_000.0));
    });
}

/// The settings of each band have inputs of their own, and the switches have none.
#[test]
fn the_label_of_each_control_finds_its_input() {
    let (mut node, controls) = three_band::<f32>();
    let rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let declaration = rig.declaration();
    let (switches, moved): (Vec<_>, Vec<_>) = controls
        .params()
        .into_iter()
        .partition(|param| param.unit().step_count().is_some());
    let find = |param: &NamedParam| declaration.find_audio_input(control_label(param.cell()));
    assert_eq!(switches.len(), 6);
    assert!(switches.iter().all(|param| find(param).is_none()));
    let found: Vec<_> = moved.iter().map(find).collect();
    let inputs = declaration.audio_inputs().iter().skip(THREE.signals);
    let inputs: Vec<_> = inputs.map(|(port, _)| Some(port)).collect();
    assert_eq!(found, inputs, "in the order of the list");
}
