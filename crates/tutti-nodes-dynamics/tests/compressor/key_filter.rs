//! The key filter: the magnitude a detector reads through a high-pass and a band-pass, the control
//! inputs of the filter's cutoff and quality, and the checks every node passes with a filter on.

use crate::support::blocks;
use std::f64::consts::PI;
use tutti_buffers::ChannelMap;
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Shape, Source, change_while_skipped_is_heard, f32_agrees_with_f64,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::played;
use tutti_nodes_dynamics::{Compressor, CompressorControls, Key, KeyFilterControls, KeyFilterKind};
use tutti_units::{CompressionRatio, Db, Hz, Q, Seconds};

const RATE: f64 = 48_000.0;

/// The signal, the key, and the five control inputs and the filter's two.
const FILTERED: Shape = Shape::new(2, 7);

/// A mono side-chain compressor at -18 dB and 4:1 with instant times, so that its gain is the curve
/// of the level its detector reads at that very frame, with a key filter of `kind` at `cutoff` and
/// `quality`.
fn filtered(
    kind: KeyFilterKind,
    cutoff: f64,
    quality: f64,
) -> (Compressor<f64>, CompressorControls, KeyFilterControls) {
    let (node, controls) = Compressor::new(ChannelMap::MONO, Key::SideChain);
    controls.threshold.store(Db::new(-18.0));
    controls.ratio.store(CompressionRatio::new(4.0).unwrap());
    controls.attack.store(Seconds::new(0.0));
    controls.release.store(Seconds::new(0.0));
    let (node, filter) = node.with_key_filter(kind);
    filter.cutoff.store(Hz::new(cutoff));
    filter.quality.store(Q::clamped(quality));
    (node, controls, filter)
}

/// The deepest cut, in dB, of a constant signal of 0.1 while the key is a sine of amplitude 1 at
/// `frequency`, over the last 4800 of 48 000 frames, the filter's control inputs reading
/// `cutoff_input` and `quality_input`.
fn deepest_cut(
    node: Compressor<f64>,
    frequency: f64,
    cutoff_input: f64,
    quality_input: f64,
) -> f64 {
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_signal(1, Source::Sine(frequency / RATE))
        .with_control(5, Source::Constant(cutoff_input))
        .with_control(6, Source::Constant(quality_input));
    let out = played(Instance::new(node), FILTERED, &blocks(100, step));
    let lowest = out[out.len() - 4800..]
        .iter()
        .copied()
        .fold(f64::MAX, f64::min);
    -20.0 * (lowest / 0.1).log10()
}

/// The cut, in dB, the curve of -18 dB at 4:1 asks for a key whose amplitude is `magnitude`.
fn cut_of(magnitude: f64) -> f64 {
    ((20.0 * magnitude.log10() + 18.0) * 0.75).max(0.0)
}

/// The frequency `f` over the cutoff `fc` as the bilinear transform sees them.
fn warped(f: f64, fc: f64) -> f64 {
    (PI * f / RATE).tan() / (PI * fc / RATE).tan()
}

/// The magnitude of the second-order high-pass of quality `q` at `f`: `w² / |1 - w² + jw/q|`.
fn high_pass(f: f64, fc: f64, q: f64) -> f64 {
    let w = warped(f, fc);
    w * w / (1.0 - w * w).hypot(w / q)
}

/// The magnitude of the band-pass of unity peak: `(w/q) / |1 - w² + jw/q|`.
fn band_pass(f: f64, fc: f64, q: f64) -> f64 {
    let w = warped(f, fc);
    (w / q) / (1.0 - w * w).hypot(w / q)
}

/// The sampled peak of a sine of 48 samples a period is within 0.02 dB of its amplitude, and the
/// cut is three quarters of the level.
const PEAK_DB: f64 = 0.03;

#[test]
fn a_high_passed_key_drives_the_gain_with_the_high_pass_of_its_level() {
    let q = std::f64::consts::FRAC_1_SQRT_2;
    for frequency in [1_000.0, 500.0, 100.0] {
        let got = deepest_cut(
            filtered(KeyFilterKind::HighPass, 1_000.0, q).0,
            frequency,
            0.0,
            0.0,
        );
        let want = cut_of(high_pass(frequency, 1_000.0, q));
        assert!(
            (got - want).abs() <= PEAK_DB,
            "{frequency} Hz: cut {got} dB, want {want}"
        );
    }
}

#[test]
fn a_band_passed_key_drives_the_gain_with_the_band_pass_of_its_level_at_the_quality_of_the_cell() {
    for (frequency, q) in [(1_000.0, 4.0), (500.0, 0.5), (500.0, 4.0)] {
        let got = deepest_cut(
            filtered(KeyFilterKind::BandPass, 1_000.0, q).0,
            frequency,
            0.0,
            0.0,
        );
        let want = cut_of(band_pass(frequency, 1_000.0, q));
        assert!(
            (got - want).abs() <= PEAK_DB,
            "{frequency} Hz at a quality of {q}: cut {got} dB, want {want}"
        );
    }
}

#[test]
fn the_filter_inputs_move_the_cutoff_in_octaves_and_add_to_the_quality() {
    // 500 Hz moved up by an octave is 1 kHz, and a quality of 1 with 3 added is 4.
    let got = deepest_cut(
        filtered(KeyFilterKind::BandPass, 500.0, 1.0).0,
        500.0,
        1.0,
        3.0,
    );
    let want = cut_of(band_pass(500.0, 1_000.0, 4.0));
    assert!((got - want).abs() <= PEAK_DB, "cut {got} dB, want {want}");
}

/// A de-esser is a compressor with a band-pass on its own signal: a tone at the centre is turned
/// down and one far under it is not.
#[test]
fn a_band_pass_on_its_own_signal_turns_down_the_centre_and_leaves_a_low_tone_alone() {
    let de_esser = || {
        let (node, controls) = Compressor::<f64>::new(ChannelMap::MONO, Key::Own);
        controls.threshold.store(Db::new(-18.0));
        controls.attack.store(Seconds::new(0.001));
        controls.release.store(Seconds::new(0.1));
        let (node, filter) = node.with_key_filter(KeyFilterKind::BandPass);
        filter.quality.store(Q::clamped(2.0));
        Instance::new(node)
    };
    let shape = Shape::new(1, 7);
    let peak = |frequency: f64| {
        let step = InputBlock::new(480, Source::Sine(frequency / RATE), Source::Silence);
        let out = played(de_esser(), shape, &blocks(100, step));
        out[out.len() - 4800..]
            .iter()
            .fold(0.0f64, |m, x| m.max(x.abs()))
    };
    // The default centre is 6 kHz. 100 Hz reaches the detector 41 dB down, under the threshold.
    assert_eq!(peak(100.0), peak_of_sine(100.0));
    let centre = 20.0 * peak(6_000.0).log10();
    assert!(centre < -8.0, "the centre is left at {centre} dB");
}

/// The largest sample of the sine of `frequency` over its last 4800 of 48 000 frames.
fn peak_of_sine(frequency: f64) -> f64 {
    (43_200..48_000)
        .map(|n| Source::Sine(frequency / RATE).sample_at(0, 0, n).abs())
        .fold(0.0, f64::max)
}

#[test]
fn a_key_filter_adds_the_cutoff_and_quality_inputs_after_the_makeups() {
    let (mut node, _, _) = filtered(KeyFilterKind::HighPass, 100.0, 0.7);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.audio_inputs().len(), 9);
}

#[test]
fn the_compressor_passes_the_checks_with_a_filtered_key() {
    let config = RenderConfig::default();
    for kind in [KeyFilterKind::HighPass, KeyFilterKind::BandPass] {
        let make = || moving_filtered::<f32>(kind);
        let shape = FILTERED;
        writes_every_output_sample(make, shape, config).unwrap();
        non_finite_input_does_not_latch(make, shape, config).unwrap();
        silent_control_equals_knob(make, shape, config).unwrap();
        output_does_not_depend_on_the_cut(make, shape, config).unwrap();
        process_does_not_allocate(make, shape, config).unwrap();
        f32_agrees_with_f64(
            || moving_filtered::<f32>(kind),
            || moving_filtered::<f64>(kind),
            shape,
            config,
            None,
            1e-5,
        )
        .unwrap();
    }
}

/// A stereo side-chain compressor whose threshold, cutoff and quality move before every block.
fn moving_filtered<F: tutti_buffers::Float>(kind: KeyFilterKind) -> Instance<F> {
    let (node, controls) = Compressor::<F>::new(ChannelMap::STEREO, Key::SideChain);
    let (node, filter) = node.with_key_filter(kind);
    Instance::new(node).with_tweak(move |block| {
        controls
            .threshold
            .store(Db::new(-6.0 * (1 + block % 5) as f64));
        filter.cutoff.store(Hz::new(200.0 * (1 + block % 7) as f64));
        filter.quality.store(Q::clamped(0.5 + (block % 3) as f64));
    })
}

#[test]
fn honouring_the_idle_reports_of_a_filtered_compressor_gives_the_same_bits() {
    let step = |signal| InputBlock::new(64, signal, Source::Silence).with_signal(1, signal);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 200]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    let summary = idle_is_honest(
        || {
            let (node, controls) = Compressor::<f32>::new(ChannelMap::MONO, Key::SideChain);
            controls.release.store(Seconds::new(0.002));
            Instance::new(node.with_key_filter(KeyFilterKind::HighPass).0)
        },
        FILTERED,
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(summary.skipped > 20, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_cutoff_written_while_a_filtered_compressor_is_skipped_is_heard() {
    change_while_skipped_is_heard(
        || {
            let (node, controls, filter) = filtered(KeyFilterKind::HighPass, 20.0, 0.7);
            controls.release.store(Seconds::new(0.002));
            let cutoff = filter.cutoff;
            (Instance::new(node), move || cutoff.store(Hz::new(20_000.0)))
        },
        FILTERED,
        RenderConfig::default(),
        Gap::new(400),
        1e-6,
    )
    .unwrap();
}
