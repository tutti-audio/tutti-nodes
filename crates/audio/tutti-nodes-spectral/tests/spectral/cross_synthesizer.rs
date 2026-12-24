//! The vocoder over a window of 1024 frames and a hop of 256 for where the modulator puts the
//! carrier's energy, and over a window of 256 and a hop of 64 for the checks every node passes.

use crate::drive::{assert_rests_into_a_new_stream, drive, drive_writing, energy};
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask as dsp;
use tutti_dsp_stft::{ColaGeometry, StftGeometry};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, Source, amplitude, assert_same_bits, every_cell_wakes,
    f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest,
    impulse_is_centred_on_latency, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render_honouring_idle, script,
    sound_between_silences, writes_every_output_sample,
};
use tutti_nodes_spectral::{
    CrossSynthesizer, CrossSynthesizerControls, CrossSynthesizerError, EnvelopeLifter, FftFloat,
    HopSize, Lifter, WindowLength,
};
use tutti_units::{Latency, Losses, SampleRate, Samples};

/// The carrier and the modulator.
const SHAPE: Shape = Shape {
    signals: 2,
    controls: 0,
};

fn window(frames: usize) -> WindowLength {
    WindowLength::new(Samples::new(frames)).unwrap()
}

/// A hop of a quarter of the window.
fn hop(window: usize) -> HopSize {
    HopSize::new(Samples::new(window / 4)).unwrap()
}

fn lifter(cutoff: usize) -> Lifter {
    Lifter::new(cutoff).unwrap()
}

fn controlled<F: Float + FftFloat>(
    map: ChannelMap,
    frames: usize,
) -> (CrossSynthesizer<F>, CrossSynthesizerControls) {
    CrossSynthesizer::new(map, window(frames), hop(frames), lifter(30)).expect("a vocoder")
}

fn vocoder<F: Float + FftFloat>(map: ChannelMap, frames: usize) -> CrossSynthesizer<F> {
    controlled(map, frames).0
}

fn instance<F: Float + FftFloat>(map: ChannelMap) -> Instance<F> {
    Instance::new(vocoder::<F>(map, 256))
}

/// `frames` samples of `source` on the port `port`, channel `channel`.
fn signal(source: Source, port: usize, channel: usize, frames: u64) -> Vec<f64> {
    (0..frames)
        .map(|n| source.sample_at(port, channel, n))
        .collect()
}

/// The power of the last 8192 frames of `out` in the 9 frequencies 1/1024 apart around `centre`
/// cycles per frame.
fn band(out: &[f64], centre: f64) -> f64 {
    (-4..=4)
        .map(|k| amplitude(out, centre + f64::from(k) / 1_024.0, 8_192).powi(2))
        .sum()
}

#[test]
fn noise_under_a_sine_takes_its_energy_at_the_sines_frequency() {
    let carrier = signal(Source::Noise(0.5), 0, 0, 16_384);
    // Near 3 kHz and 9 kHz at 48 kHz, each half a bin off the grid of the window: on a bin, a Hann
    // window leaves a sine three bins and rounding, which has next to no envelope.
    let (low, high) = (64.5 / 1_024.0, 192.5 / 1_024.0);
    for (pitch, other) in [(low, high), (high, low)] {
        let modulator = signal(Source::Sine(pitch), 1, 0, 16_384);
        let node =
            CrossSynthesizer::<f64>::new(ChannelMap::MONO, window(1_024), hop(1_024), lifter(100))
                .unwrap();
        let out = drive(
            node.0,
            RenderConfig::default(),
            &[carrier.clone(), modulator],
        );
        // White noise has as much at the one frequency as at the other; the output has 30 dB more
        // at the modulator's.
        let (at, away) = (band(&out[0], pitch), band(&out[0], other));
        assert!(at > 1e3 * away, "{pitch}: {at} against {away}");
        assert!(at > 1e-2, "{pitch}: {at}");
    }
}

#[test]
fn each_channel_is_the_dsps_over_that_channel_of_carrier_and_modulator() {
    // Both inputs sound for 2048 frames, past which the output rings out.
    let burst = |port, channel| {
        let mut x = signal(Source::Noise(0.5), port, channel, 2_048);
        x.resize(4_096, 0.0);
        x
    };
    let inputs = [burst(0, 0), burst(0, 1), burst(1, 0), burst(1, 1)];
    let out = drive(
        vocoder::<f64>(ChannelMap::STEREO, 256),
        RenderConfig::default(),
        &inputs,
    );
    let geometry = ColaGeometry::try_from(StftGeometry::new(
        SampleRate::HZ_48000,
        window(256),
        hop(256),
    ))
    .unwrap();
    for c in 0..2 {
        let mut synth = dsp::CrossSynthesizer::<f64>::new(geometry, lifter(30)).unwrap();
        let pair: Vec<f64> = inputs[c].iter().chain(&inputs[2 + c]).copied().collect();
        let mut want = vec![0.0; pair.len()];
        synth
            .process(
                Planes::new(&pair, ChannelCount::STEREO).unwrap(),
                PlanesMut::new(&mut want, ChannelCount::STEREO).unwrap(),
            )
            .unwrap();
        assert_same_bits(&out[c], &want[..4_096], "the dsp's channel");
    }
}

#[test]
fn a_silent_modulator_gives_silence() {
    let out = drive(
        vocoder::<f64>(ChannelMap::MONO, 256),
        RenderConfig::default(),
        &[signal(Source::Noise(0.5), 0, 0, 2_048), vec![0.0; 2_048]],
    );
    assert_eq!(energy(&out[0]), 0.0);
}

#[test]
fn the_declared_latency_of_a_vocoder_is_the_window() {
    let mut node = vocoder::<f64>(ChannelMap::STEREO, 1_024);
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    assert_eq!(
        declaration.latency(),
        Latency::new(Samples::new(1_024)).unwrap()
    );
}

#[test]
fn the_vocoders_ports_are_the_carrier_then_the_modulator_then_the_output() {
    let mut node = vocoder::<f32>(ChannelMap::STEREO, 256);
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(inputs, [ChannelMap::STEREO, ChannelMap::STEREO]);
    assert_eq!(declaration.audio_outputs().len(), 1);
}

#[test]
fn an_odd_window_and_a_lifter_past_half_the_window_are_refused() {
    let odd = CrossSynthesizer::<f32>::new(ChannelMap::MONO, window(255), hop(20), lifter(4));
    assert!(odd.is_err());
    let long = CrossSynthesizer::<f32>::new(ChannelMap::MONO, window(256), hop(256), lifter(128));
    assert!(matches!(long, Err(CrossSynthesizerError::Envelope(_))));
}

#[test]
fn the_vocoder_reports_after_the_latency_and_the_dsps_tail() {
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(100, 64, Source::Silence, Source::Silence));
    let rendered = render_honouring_idle(
        instance::<f64>(ChannelMap::MONO),
        SHAPE,
        RenderConfig::default(),
        &steps,
    );
    // The first block that ends past the latency of 256 and the tail of 255.
    assert_eq!(100 - rendered.skipped, (256 + 255) / 64 + 1);
}

#[test]
fn honouring_a_vocoders_idle_reports_gives_the_same_bits() {
    let summary = idle_is_honest(
        || instance::<f32>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 200),
    );
    assert!(summary.skipped > 100, "skipped {}", summary.skipped);
}

#[test]
fn a_vocoder_that_rested_starts_again_as_a_new_one_whatever_the_blocks_are() {
    assert_rests_into_a_new_stream(|| vocoder::<f64>(ChannelMap::MONO, 256), 2);
}

fn every_check<F: Float + FftFloat>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || instance::<F>(map);
    writes_every_output_sample(make, SHAPE, config);
    non_finite_input_does_not_latch(make, SHAPE, config);
    process_does_not_allocate(make, SHAPE, config);
    output_does_not_depend_on_the_cut(make, SHAPE, config);
}

#[test]
fn the_vocoder_passes_the_checks_at_both_widths() {
    every_check::<f32>(ChannelMap::MONO);
    every_check::<f32>(ChannelMap::STEREO);
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn an_impulse_on_carrier_and_modulator_is_centred_on_the_latency() {
    impulse_is_centred_on_latency(
        || instance::<f64>(ChannelMap::MONO),
        SHAPE,
        RenderConfig::default(),
    );
}

#[test]
fn a_vocoder_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || instance::<f64>(ChannelMap::MONO),
            SHAPE,
            RenderConfig::default(),
            first,
        );
    }
}

#[test]
fn the_two_widths_play_the_same_vocoder() {
    f32_agrees_with_f64(
        || instance::<f32>(ChannelMap::STEREO),
        || instance::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        1e-3,
    );
}

/// The frame the lifter moves at, in the middle of the sound.
const MOVED_AT: usize = 4_096;

fn noise(port: usize) -> Vec<f64> {
    signal(Source::Noise(0.5), port, 0, 8_192)
}

/// What the dsp makes of the noise carrier and modulator, the lifter moved to `to` at
/// [`MOVED_AT`].
fn dsp_moved(to: Option<usize>) -> Vec<f64> {
    let geometry = ColaGeometry::try_from(StftGeometry::new(
        SampleRate::HZ_48000,
        window(256),
        hop(256),
    ))
    .unwrap();
    let mut synth = dsp::CrossSynthesizer::<f64>::new(geometry, lifter(30)).unwrap();
    let (carrier, modulator) = (noise(0), noise(1));
    let mut out = Vec::new();
    for range in [0..MOVED_AT, MOVED_AT..8_192] {
        if range.start == MOVED_AT
            && let Some(to) = to
        {
            synth.set_lifter(lifter(to)).unwrap();
        }
        let frames = range.len();
        let pair: Vec<f64> = carrier[range.clone()]
            .iter()
            .chain(&modulator[range])
            .copied()
            .collect();
        let mut both = vec![0.0; 2 * frames];
        synth
            .process(
                Planes::new(&pair, ChannelCount::STEREO).unwrap(),
                PlanesMut::new(&mut both, ChannelCount::STEREO).unwrap(),
            )
            .unwrap();
        out.extend_from_slice(&both[..frames]);
    }
    out
}

/// The node over the noise, `cutoff` written at [`MOVED_AT`], and its controls.
fn written(cutoff: usize) -> (Vec<f64>, CrossSynthesizerControls) {
    let (node, controls) = controlled::<f64>(ChannelMap::MONO, 256);
    let cells = controls.clone();
    let mut out = drive_writing(
        node,
        RenderConfig::default(),
        &[noise(0), noise(1)],
        MOVED_AT,
        move || cells.lifter.store(EnvelopeLifter(lifter(cutoff))),
    );
    (out.remove(0), controls)
}

#[test]
fn a_lifter_written_to_a_running_vocoder_moves_it_as_the_dsps_setter_does() {
    let (out, controls) = written(4);
    let want = dsp_moved(Some(4));
    assert_ne!(want, dsp_moved(None), "the move changes nothing");
    assert_same_bits(&out, &want, "the lifter");
    assert_eq!(controls.refused.get(), Losses::default());
}

#[test]
fn a_lifter_past_half_the_window_is_refused_and_counted() {
    // Half of a window of 256 is 128, which a cutoff has to be under.
    let (out, controls) = written(128);
    assert_same_bits(&out, &dsp_moved(None), "the lifter it had");
    assert_eq!(controls.refused.get(), Losses::refused(1));
}

#[test]
fn a_lifter_refused_before_the_node_is_prepared_is_counted() {
    let (node, controls) = controlled::<f64>(ChannelMap::MONO, 256);
    controls.lifter.store(EnvelopeLifter(lifter(1_000)));
    let out = drive(node, RenderConfig::default(), &[noise(0), noise(1)]);
    assert_same_bits(&out[0], &dsp_moved(None), "the lifter it was built with");
    assert_eq!(controls.refused.get(), Losses::refused(1));
}

#[test]
fn every_cell_of_the_vocoder_wakes_it() {
    every_cell_wakes(
        || {
            let (node, controls) = controlled::<f64>(ChannelMap::MONO, 256);
            let CrossSynthesizerControls { lifter, refused: _ } = controls;
            let write = CellWrite::new("lifter", move || {
                lifter.store(EnvelopeLifter(Lifter::new(4).unwrap()));
            });
            (Instance::new(node), vec![write])
        },
        SHAPE,
        1,
        RenderConfig::default(),
        SkipWrite::new(320),
        0.0,
    );
}
