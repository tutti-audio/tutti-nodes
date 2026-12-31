//! The denoiser over a window of 1024 frames and a hop of 256 for what it does to a sine in noise,
//! and over a window of 256 and a hop of 64 for the checks every node passes.

use crate::drive::{assert_rests_into_a_new_stream, drive, drive_writing, energy, late};
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask as dsp;
use tutti_dsp_stft::{ColaGeometry, StftGeometry};
use tutti_graph_contract::{
    Change, Gap, Instance, Shape, Source, every_change_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{assert_same_bits, played, script};
use tutti_nodes_spectral::{
    Bin, ColumnCount, Denoiser, DenoiserControls, DenoiserError, FftFloat, HopSize,
    LogSpectralAmplitude, NoiseProfile, OverSubtraction, ProfileCell, SearchWindow,
    SmoothedControls, Smoothing, SpectralFloor, SpectralSubtraction, Spectrum, SubtractionControls,
    TunedRule, Wiener, WindowLength,
};
use tutti_param::Controls;
use tutti_units::{Db, Latency, SampleRate, Samples, Seconds, Tail};

const SHAPE: Shape = Shape::new(1, 2);

/// How far down the dsp's tail is asked for, as the nodes ask: 120 dB.
const FLOOR: Db = Db::new(-120.0);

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

fn denoiser<F: Float + FftFloat, R: TunedRule>(
    map: ChannelMap,
    frames: usize,
    rule: R,
    level: f64,
) -> (Denoiser<F, R>, DenoiserControls<F, R>) {
    Denoiser::new(map, window(frames), hop(frames), rule, flat(frames, level)).expect("a denoiser")
}

fn subtraction<F: Float + FftFloat>(
    map: ChannelMap,
    frames: usize,
    level: f64,
) -> (Fixed<F>, ProfileCell<F>) {
    let (node, controls) = denoiser(map, frames, SpectralSubtraction::default(), level);
    (node, controls.profile)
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
    let (node, _) = Denoiser::<f64, _, _>::tracking(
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
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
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
    assert_eq!(dsp.tail(FLOOR), Tail::Finite(Samples::new(255)));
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
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {}", summary.skipped);
}

fn every_check<F: Float + FftFloat>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(
        || Instance::new(subtraction::<F>(map, 256, 1.0).0),
        SHAPE,
        config,
    )
    .unwrap();
}

#[test]
fn the_denoiser_passes_the_checks_at_both_widths() {
    every_check::<f32>(ChannelMap::MONO);
    every_check::<f32>(ChannelMap::STEREO);
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn a_denoiser_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(subtraction::<f64>(ChannelMap::MONO, 256, 1.0).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn the_two_widths_play_the_same_denoiser_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-4,
    )
    .unwrap();
}

#[test]
fn a_denoiser_that_rested_tracks_the_noise_anew_whatever_the_blocks_are() {
    assert_rests_into_a_new_stream(
        || {
            Denoiser::<f64, _, _>::tracking(
                ChannelMap::MONO,
                window(256),
                hop(256),
                SpectralSubtraction::default(),
                SearchWindow::new(8, 12).unwrap(),
            )
            .unwrap()
            .0
        },
        1,
    );
}

/// The frame a control moves at.
const MOVED_AT: usize = 4_096;

/// A sine in noise, loud enough over the profile for each setting to move the gains.
fn mixture() -> Vec<f64> {
    let (sine, noise) = sine_and_noise(8_192);
    sine.iter().zip(&noise).map(|(a, b)| a + b).collect()
}

/// The level of the profile the controls are heard against.
fn level() -> f64 {
    noise_level(256, 0.1)
}

/// What the dsp makes of the mixture, `change` made to its rule at [`MOVED_AT`].
fn dsp_changed<R: TunedRule>(rule: R, change: impl FnOnce(&mut R)) -> Vec<f64> {
    let input = mixture();
    let mut denoiser = dsp::Denoiser::new(
        ChannelCount::MONO,
        geometry(256),
        rule,
        flat::<f64>(256, level()),
    )
    .unwrap();
    let mut out = vec![0.0; input.len()];
    let (before, after) = out.split_at_mut(MOVED_AT);
    denoiser
        .process(Planes::mono(&input[..MOVED_AT]), PlanesMut::mono(before))
        .unwrap();
    change(denoiser.rule_mut());
    denoiser
        .process(Planes::mono(&input[MOVED_AT..]), PlanesMut::mono(after))
        .unwrap();
    out
}

/// Panics unless the node over `rule`, its cells written by `write` at [`MOVED_AT`], is the dsp's
/// stream with `change` made there, and not the stream nothing moved.
fn assert_written<R: TunedRule>(
    rule: &R,
    write: impl FnOnce(&R::Cells),
    change: impl FnOnce(&mut R),
    what: &str,
) {
    let (node, controls) = denoiser::<f64, _>(ChannelMap::MONO, 256, rule.clone(), level());
    let out = drive_writing(
        node,
        RenderConfig::default(),
        &[mixture()],
        MOVED_AT,
        move || write(&controls.rule),
    );
    let want = dsp_changed(rule.clone(), change);
    assert_ne!(
        want,
        dsp_changed(rule.clone(), |_| {}),
        "{what}: the move changes nothing"
    );
    assert_same_bits(&out[0], &want, what);
}

/// Panics unless the node over `rule`, `offset` on the control input `index` from [`MOVED_AT`], is
/// the dsp's stream with `change` made there.
fn assert_added<R: TunedRule>(
    rule: &R,
    index: usize,
    offset: f64,
    change: impl FnOnce(&mut R),
    what: &str,
) {
    let (node, _) = denoiser::<f64, _>(ChannelMap::MONO, 256, rule.clone(), level());
    let step = (0..8_192)
        .map(|n| if n < MOVED_AT { 0.0 } else { offset })
        .collect();
    let mut inputs = vec![mixture(), vec![0.0; 8_192], vec![0.0; 8_192]];
    inputs[1 + index] = step;
    let out = drive(node, RenderConfig::default(), &inputs);
    let want = dsp_changed(rule.clone(), change);
    assert_ne!(
        want,
        dsp_changed(rule.clone(), |_| {}),
        "{what}: the move changes nothing"
    );
    assert_same_bits(&out[0], &want, what);
}

fn wiener_rule() -> Wiener {
    Wiener::new(
        bins(256),
        Smoothing::new(0.5).unwrap(),
        SpectralFloor::new(0.05).unwrap(),
    )
}

fn log_spectral_rule() -> LogSpectralAmplitude {
    LogSpectralAmplitude::new(
        bins(256),
        Smoothing::new(0.5).unwrap(),
        SpectralFloor::new(0.05).unwrap(),
    )
}

fn floor(x: f64) -> SpectralFloor {
    SpectralFloor::new(x).unwrap()
}

fn smoothing(x: f64) -> Smoothing {
    Smoothing::new(x).unwrap()
}

#[test]
fn each_setting_of_a_subtraction_moves_a_running_denoiser_as_the_dsps_setter_does() {
    let rule = SpectralSubtraction::default();
    let factor = OverSubtraction::new(5.0).unwrap();
    assert_written(
        &rule,
        |c| c.over_subtraction.store(OverSubtraction::new(5.0).unwrap()),
        |r| r.set_over_subtraction(factor),
        "the over-subtraction",
    );
    assert_written(
        &rule,
        |c| c.floor.store(SpectralFloor::new(0.5).unwrap()),
        |r| r.set_floor(floor(0.5)),
        "the floor",
    );
    assert_added(
        &rule,
        0,
        3.0,
        |r| r.set_over_subtraction(factor),
        "the over-subtraction input",
    );
    assert_added(
        &rule,
        1,
        0.45,
        |r| r.set_floor(floor(0.5)),
        "the floor input",
    );
}

#[test]
fn each_setting_of_a_wiener_rule_moves_a_running_denoiser_as_the_dsps_setter_does() {
    let rule = wiener_rule();
    assert_written(
        &rule,
        |c| c.smoothing.store(Smoothing::new(0.875).unwrap()),
        |r| r.set_smoothing(smoothing(0.875)),
        "the smoothing",
    );
    assert_written(
        &rule,
        |c| c.floor.store(SpectralFloor::new(0.5).unwrap()),
        |r| r.set_floor(floor(0.5)),
        "the floor",
    );
    assert_added(
        &rule,
        0,
        0.375,
        |r| r.set_smoothing(smoothing(0.875)),
        "the smoothing input",
    );
    assert_added(
        &rule,
        1,
        0.45,
        |r| r.set_floor(floor(0.5)),
        "the floor input",
    );
}

#[test]
fn each_setting_of_a_log_spectral_rule_moves_a_running_denoiser_as_the_dsps_setter_does() {
    let rule = log_spectral_rule();
    assert_written(
        &rule,
        |c| c.smoothing.store(Smoothing::new(0.875).unwrap()),
        |r| r.set_smoothing(smoothing(0.875)),
        "the smoothing",
    );
    assert_written(
        &rule,
        |c| c.floor.store(SpectralFloor::new(0.5).unwrap()),
        |r| r.set_floor(floor(0.5)),
        "the floor",
    );
    assert_added(
        &rule,
        0,
        0.375,
        |r| r.set_smoothing(smoothing(0.875)),
        "the smoothing input",
    );
    assert_added(
        &rule,
        1,
        0.45,
        |r| r.set_floor(floor(0.5)),
        "the floor input",
    );
}

#[test]
fn every_cell_of_the_denoiser_wakes_it() {
    let shape_wakes = |make: &mut dyn FnMut() -> (Instance<f64>, Vec<Change>)| {
        every_change_wakes(make, SHAPE, 0, RenderConfig::default(), Gap::new(320), 0.0).unwrap();
    };
    shape_wakes(&mut || {
        let (node, controls) = denoiser::<f64, _>(
            ChannelMap::MONO,
            256,
            SpectralSubtraction::default(),
            level(),
        );
        let SubtractionControls {
            over_subtraction,
            floor,
        } = controls.rule;
        let writes = vec![
            Change::new("over-subtraction", move || {
                over_subtraction.store(OverSubtraction::new(5.0).unwrap());
            }),
            Change::new("floor", move || {
                floor.store(SpectralFloor::new(0.5).unwrap())
            }),
        ];
        (Instance::new(node), writes)
    });
    shape_wakes(&mut || {
        let (node, controls) = denoiser::<f64, _>(ChannelMap::MONO, 256, wiener_rule(), level());
        let SmoothedControls { smoothing, floor } = controls.rule;
        let writes = vec![
            Change::new("smoothing", move || {
                smoothing.store(Smoothing::new(0.9).unwrap())
            }),
            Change::new("floor", move || {
                floor.store(SpectralFloor::new(0.5).unwrap())
            }),
        ];
        (Instance::new(node), writes)
    });
}

#[test]
fn a_denoisers_controls_name_the_settings_of_its_rule() {
    let (_node, controls) = denoiser::<f64, _>(ChannelMap::MONO, 256, wiener_rule(), level());
    let names: Vec<_> = controls
        .params()
        .iter()
        .map(|param| param.name().to_owned())
        .collect();
    assert_eq!(names, ["rule.smoothing", "rule.floor"]);
}
