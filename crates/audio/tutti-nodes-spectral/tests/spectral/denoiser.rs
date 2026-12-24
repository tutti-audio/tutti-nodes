//! The denoiser over a window of 1024 frames and a hop of 256 for what it does to a sine in noise,
//! and over a window of 256 and a hop of 64 for the checks every node passes.

use crate::drive::{drive, drive_in, energy, late};
use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_spectral_mask as dsp;
use tutti_dsp_stft::{ColaGeometry, StftGeometry};
use tutti_graph_node::{Node, RenderConfig, RenderMode};
use tutti_nodes_contract::{
    Instance, Shape, Source, assert_same_bits, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, impulse_is_centred_on_latency,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, played,
    process_does_not_allocate, render_honouring_idle, script, sound_between_silences,
    writes_every_output_sample,
};
use tutti_nodes_spectral::{
    Bin, ColumnCount, Denoiser, DenoiserError, FftFloat, HopSize, NoiseProfile, ProfileCell,
    SearchWindow, Smoothing, SpectralFloor, SpectralSubtraction, Spectrum, Wiener, WindowLength,
};
use tutti_units::{Latency, SampleRate, Samples, Seconds, Tail};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

/// 64 cycles in 4096 frames: 750 Hz at 48 kHz, bin 16 of a window of 1024.
const PITCH: f64 = 64.0 / 4_096.0;

fn window(frames: usize) -> WindowLength {
    WindowLength::new(Samples::new(frames)).unwrap()
}

/// A hop of a quarter of the window.
fn hop(window: usize) -> HopSize {
    HopSize::new(Samples::new(window / 4)).unwrap()
}

fn bins(window: usize) -> ColumnCount<Bin> {
    ColumnCount::new(window / 2 + 1)
}

/// A profile of `level` in every bin of a window of `frames`.
fn flat<F: Float + FftFloat>(frames: usize, level: f64) -> NoiseProfile<F> {
    let magnitudes = vec![F::from_design(level); frames / 2 + 1];
    NoiseProfile::from_magnitudes(Spectrum::new(&magnitudes)).unwrap()
}

/// The mean magnitude of a bin of uniform noise in `-amplitude..amplitude` under a Hann window of
/// `frames`: the bin is a complex Gaussian whose power is the variance of the noise times the sum
/// of the squared window, `3 frames / 8`, so its magnitude is Rayleigh with mean
/// `sqrt(pi / 4 * power)`.
fn noise_level(frames: usize, amplitude: f64) -> f64 {
    let power = amplitude * amplitude / 3.0 * 3.0 * frames as f64 / 8.0;
    (std::f64::consts::FRAC_PI_4 * power).sqrt()
}

type Fixed<F> = Denoiser<F, SpectralSubtraction>;

fn subtraction<F: Float + FftFloat>(
    map: ChannelMap,
    frames: usize,
    level: f64,
) -> (Fixed<F>, ProfileCell<F>) {
    Denoiser::new(
        map,
        window(frames),
        hop(frames),
        SpectralSubtraction::default(),
        flat(frames, level),
    )
    .expect("a denoiser")
}

fn geometry(frames: usize) -> ColaGeometry {
    ColaGeometry::try_from(StftGeometry::new(
        SampleRate::HZ_48000,
        window(frames),
        hop(frames),
    ))
    .unwrap()
}

/// The sine of amplitude a half at [`PITCH`], and the noise of amplitude 0.1 under it.
fn sine_and_noise(frames: u64) -> (Vec<f64>, Vec<f64>) {
    let sine = (0..frames)
        .map(|n| 0.5 * Source::Sine(PITCH).sample_at(0, 0, n))
        .collect();
    let noise = (0..frames)
        .map(|n| Source::Noise(0.1).sample_at(0, 0, n))
        .collect();
    (sine, noise)
}

/// The ratio of the energy of `clean` to that of what `out` differs from it, in dB, past the first
/// 4096 frames.
fn snr(clean: &[f64], out: &[f64]) -> f64 {
    let residual: Vec<f64> = out.iter().zip(clean).map(|(y, x)| y - x).collect();
    10.0 * (energy(&clean[4_096..]) / energy(&residual[4_096..])).log10()
}

#[test]
fn the_denoiser_raises_the_snr_of_a_sine_in_noise_by_fifteen_decibels() {
    let (sine, noise) = sine_and_noise(24_000);
    let input: Vec<f64> = sine.iter().zip(&noise).map(|(a, b)| a + b).collect();
    // A sine of amplitude 1/2 has a power of 1/8, noise in -0.1..0.1 one of 0.01/3: 15.7 dB.
    let before = snr(&sine, &input);
    assert!((before - 15.7).abs() < 0.2, "{before}");
    let level = noise_level(1_024, 0.1);
    let (subtract, _) = subtraction::<f64>(ChannelMap::MONO, 1_024, level);
    let wiener = Wiener::new(
        bins(1_024),
        Smoothing::new(0.98).unwrap(),
        SpectralFloor::new(0.05).unwrap(),
    );
    let (wiener, _) = Denoiser::new(
        ChannelMap::MONO,
        window(1_024),
        hop(1_024),
        wiener,
        flat::<f64>(1_024, level),
    )
    .unwrap();
    let clean = late(&sine, 1_024);
    let config = RenderConfig::default();
    let inputs = [input];
    for (name, out) in [
        ("subtraction", drive(subtract, config, &inputs)),
        ("wiener", drive(wiener, config, &inputs)),
    ] {
        let after = snr(&clean, &out[0]);
        assert!(after - before > 15.0, "{name}: {before} dB to {after} dB");
    }
}

/// The dsp denoiser fed `input` in one call.
fn dsp_output<N: dsp::NoiseSource<f64>>(noise: N, input: &[f64]) -> Vec<f64> {
    let mut denoiser = dsp::Denoiser::new(
        ChannelCount::MONO,
        geometry(256),
        SpectralSubtraction::default(),
        noise,
    )
    .unwrap();
    let mut out = vec![0.0; input.len()];
    denoiser
        .process(Planes::mono(input), PlanesMut::mono(&mut out))
        .unwrap();
    out
}

/// Noise for 512 frames, then silence.
fn burst() -> Vec<f64> {
    (0..4_096)
        .map(|n| match n {
            0..512 => Source::Noise(0.5).sample_at(0, 0, n),
            _ => 0.0,
        })
        .collect()
}

#[test]
fn the_node_is_the_dsps_stream_to_the_bit_through_its_ring_out() {
    let input = burst();
    let (node, _) = subtraction::<f64>(ChannelMap::MONO, 256, noise_level(256, 0.2));
    let out = drive(node, RenderConfig::default(), std::slice::from_ref(&input));
    let want = dsp_output(flat::<f64>(256, noise_level(256, 0.2)), &input);
    assert_same_bits(&out[0], &want, "the dsp's stream");
}

#[test]
fn a_tracking_denoiser_is_the_dsps_over_a_tracker_of_the_hops_period() {
    let input: Vec<f64> = (0..24_000)
        .map(|n| Source::Noise(0.3).sample_at(0, 0, n))
        .collect();
    let search = SearchWindow::new(8, 12).unwrap();
    let node = Denoiser::<f64, _, _>::tracking(
        ChannelMap::MONO,
        window(256),
        hop(256),
        SpectralSubtraction::default(),
        search,
    )
    .unwrap();
    let out = drive(node, RenderConfig::default(), std::slice::from_ref(&input));
    let tracker = dsp::MinimumStatistics::new(bins(256), search, Seconds::new(64.0 / 48_000.0));
    let want = dsp_output(tracker, &input);
    assert_same_bits(&out[0], &want, "the dsp's stream");
    // Once the tracker has a window of frames, the noise alone is turned down.
    let ratio = energy(&out[0][12_000..]) / energy(&input[12_000..]);
    assert!(ratio < 0.1, "{ratio}");
}

#[test]
fn a_published_profile_is_the_noise_from_the_next_frame() {
    let input: Vec<f64> = (0..4_096)
        .map(|n| Source::Noise(0.5).sample_at(0, 0, n))
        .collect();
    // Silent noise passes the input; a profile far over every bin leaves the floor of 0.05.
    let (node, cell) = subtraction::<f64>(ChannelMap::MONO, 256, 0.0);
    let publish = cell.clone();
    let instance = Instance::new(node).with_tweak_at(2_048, move || {
        publish.publish(flat(256, 1_000.0)).unwrap();
    });
    let out = played(
        instance,
        SHAPE,
        &script(8, 512, Source::Noise(0.5), Source::Silence),
    );
    let clean = late(&input, 256);
    for n in 0..2_048 {
        assert!((out[n] - clean[n]).abs() < 1e-9, "frame {n}");
    }
    // A window after the publication every frame that reaches the output has the new gains.
    for n in 2_560..4_096 {
        assert!((out[n] - 0.05 * clean[n]).abs() < 1e-9, "frame {n}");
    }
}

#[test]
fn a_profile_or_a_rule_of_other_bins_is_refused() {
    let (_, cell) = subtraction::<f32>(ChannelMap::MONO, 256, 0.0);
    assert!(cell.publish(flat(512, 0.0)).is_err());
    let built = Denoiser::new(
        ChannelMap::MONO,
        window(256),
        hop(256),
        SpectralSubtraction::default(),
        flat::<f32>(512, 0.0),
    );
    assert!(matches!(built, Err(DenoiserError::Bins(_))));
    let rule = Wiener::new(
        bins(512),
        Smoothing::new(0.9).unwrap(),
        SpectralFloor::new(0.0).unwrap(),
    );
    let built = Denoiser::new(
        ChannelMap::MONO,
        window(256),
        hop(256),
        rule,
        flat::<f32>(256, 0.0),
    );
    assert!(matches!(built, Err(DenoiserError::Bins(_))));
}

#[test]
fn a_window_and_hop_that_do_not_overlap_add_are_refused() {
    let built = Denoiser::new(
        ChannelMap::MONO,
        window(256),
        HopSize::new(Samples::new(256)).unwrap(),
        SpectralSubtraction::default(),
        flat::<f32>(256, 0.0),
    );
    assert!(matches!(built, Err(DenoiserError::Geometry(_))));
}

#[test]
fn the_declared_latency_is_the_window() {
    let (mut node, _) = subtraction::<f64>(ChannelMap::STEREO, 1_024, 0.0);
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    assert_eq!(
        declaration.latency(),
        Latency::new(Samples::new(1_024)).unwrap()
    );
}

#[test]
fn the_denoiser_reports_after_the_latency_and_the_dsps_tail() {
    let dsp = dsp::Denoiser::<f64, _>::new(
        ChannelCount::MONO,
        geometry(256),
        SpectralSubtraction::default(),
        flat(256, 0.0),
    )
    .unwrap();
    assert_eq!(dsp.tail(), Tail::Finite(Samples::new(255)));
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(100, 64, Source::Silence, Source::Silence));
    let (node, _) = subtraction::<f64>(ChannelMap::MONO, 256, 0.0);
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &steps);
    // The first block that ends past the latency of 256 and the tail of 255.
    assert_eq!(100 - rendered.skipped, (256 + 255) / 64 + 1);
}

/// A denoiser whose profile is replaced before every block.
fn moving<F: Float + FftFloat>(map: ChannelMap) -> Instance<F> {
    let (node, cell) = subtraction::<F>(map, 256, 1.0);
    Instance::new(node).with_tweak(move |block| {
        cell.publish(flat(256, (block % 4) as f64)).unwrap();
    })
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits() {
    let summary = idle_is_honest(
        || {
            let (node, cell) = subtraction::<f32>(ChannelMap::STEREO, 256, 1.0);
            // Published while the node is skipped.
            Instance::new(node).with_tweak_at(64 * 100, move || {
                cell.publish(flat(256, 3.0)).unwrap();
            })
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 200),
    );
    assert!(summary.skipped > 100, "skipped {}", summary.skipped);
}

fn every_check<F: Float + FftFloat>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config);
    non_finite_input_does_not_latch(make, SHAPE, config);
    process_does_not_allocate(make, SHAPE, config);
    output_does_not_depend_on_the_cut(
        || Instance::new(subtraction::<F>(map, 256, 1.0).0),
        SHAPE,
        config,
    );
}

#[test]
fn the_denoiser_passes_the_checks_at_both_widths() {
    every_check::<f32>(ChannelMap::MONO);
    every_check::<f32>(ChannelMap::STEREO);
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn an_impulse_through_a_denoiser_of_no_noise_is_centred_on_the_latency() {
    impulse_is_centred_on_latency(
        || Instance::new(subtraction::<f64>(ChannelMap::MONO, 256, 0.0).0),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
fn a_denoiser_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(subtraction::<f64>(ChannelMap::MONO, 256, 1.0).0),
            SHAPE,
            RenderConfig::default(),
            first,
        );
    }
}

#[test]
fn the_two_widths_play_the_same_denoiser_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        1e-4,
    );
}

#[test]
fn a_denoiser_that_rested_tracks_the_noise_anew_whatever_the_blocks_are() {
    // Noise, a silence longer than the ring-out, and noise from frame 9_101, inside a block.
    let play = |first: bool, block: usize| {
        let input: Vec<f64> = (0..12_000)
            .map(|n| match n {
                0..901 if first => Source::Noise(0.5).sample_at(0, 0, n),
                9_101.. => Source::Noise(0.3).sample_at(0, 0, n),
                _ => 0.0,
            })
            .collect();
        let node = Denoiser::<f64, _, _>::tracking(
            ChannelMap::MONO,
            window(256),
            hop(256),
            SpectralSubtraction::default(),
            SearchWindow::new(8, 12).unwrap(),
        )
        .unwrap();
        let config = RenderConfig::new(
            SampleRate::HZ_48000,
            MaxBlock::new(Samples::new(block)).unwrap(),
            RenderMode::Realtime,
        );
        drive_in(node, config, block, &[input]).remove(0)
    };
    let whole = play(true, 64);
    for block in [1, 17, 512] {
        assert_same_bits(&whole, &play(true, block), "the cut");
    }
    let fresh = play(false, 64);
    assert_same_bits(&whole[9_101..], &fresh[9_101..], "as a fresh stream");
}
