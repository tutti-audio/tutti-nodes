//! The envelope filter: the response at the cutoff the level sets, the control inputs and idle.

use crate::support::{
    BLOCK, blocks, every_check, honest, idle_of, idle_script, near, played_unwired, widths_agree,
};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_dynamics::{EnvelopeFilter as Dsp, EnvelopeFilterControls as DspControls};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, Step};
use tutti_nodes_dynamics::{EnvelopeFilter, EnvelopeFilterControls, FilterResponse};
use tutti_units::{Hz, Q, Samples, Seconds, Semitones};

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 5,
};

/// A sine of amplitude 1 at 1 kHz at the rate of the tests.
const KILOHERTZ: Source = Source::Sine(1_000.0 / 48_000.0);

/// A sine of amplitude 1 at 2 kHz.
const TWO_KILOHERTZ: Source = Source::Sine(2_000.0 / 48_000.0);

/// A mono filter of `response` with its base at 1 kHz, no depth, a quality of 2, an attack of 0 and a
/// release of 1 s (which holds the level at the peak of a sine), and its cells.
fn filter<F: Float>(response: FilterResponse) -> (EnvelopeFilter<F>, EnvelopeFilterControls) {
    let (node, controls) = EnvelopeFilter::new(ChannelMap::MONO, response);
    controls.base.store(Hz::new(1_000.0));
    controls.depth.store(Semitones::new(0.0));
    controls.quality.store(Q::new(2.0).unwrap());
    controls.attack.store(Seconds::new(0.0));
    controls.release.store(Seconds::new(1.0));
    (node, controls)
}

fn moving<F: Float>(map: ChannelMap, response: FilterResponse) -> Instance<F> {
    let (node, controls) = EnvelopeFilter::<F>::new(map, response);
    Instance::new(node).with_tweak(move |block| {
        controls.base.store(Hz::new(300.0 * (1 + block % 5) as f64));
        controls
            .depth
            .store(Semitones::new(12.0 * (block % 4) as f64 - 12.0));
        controls
            .quality
            .store(Q::new(0.5 + 0.5 * (block % 3) as f64).unwrap());
        controls
            .attack
            .store(Seconds::new(0.001 * (1 + block % 3) as f64));
        controls
            .release
            .store(Seconds::new(0.001 * (1 + block % 5) as f64));
    })
}

#[test]
fn the_envelope_filter_passes_the_checks_with_every_response() {
    for response in [
        FilterResponse::LowPass,
        FilterResponse::BandPass,
        FilterResponse::HighPass,
    ] {
        every_check::<f32>(|| moving(ChannelMap::MONO, response), SHAPE);
        every_check::<f64>(|| moving(ChannelMap::STEREO, response), SHAPE);
    }
}

#[test]
fn the_two_widths_play_the_same_stream() {
    widths_agree(
        || moving::<f32>(ChannelMap::STEREO, FilterResponse::LowPass),
        || moving::<f64>(ChannelMap::STEREO, FilterResponse::LowPass),
        SHAPE,
        1e-3,
    );
}

/// The peak of the last 480 frames of `node` over 40 blocks of 480 frames of `step`.
fn steady_peak(node: impl Node<f64> + 'static, step: Step) -> f64 {
    let out = played_unwired(node, SHAPE, &blocks(40, step));
    out[out.len() - 480..]
        .iter()
        .fold(0.0, |peak, x: &f64| peak.max(x.abs()))
}

fn sine(source: Source) -> Step {
    Step::new(480, source, Source::Silence)
}

#[test]
fn a_fixed_cutoff_has_the_gain_of_its_response_at_the_cutoff() {
    // A depth of 0 leaves the cutoff at the base, 1 kHz, where a second-order low-pass or high-pass of
    // quality 2 has a gain of 2 and a band-pass of unity gain 1.
    for (response, want) in [
        (FilterResponse::LowPass, 2.0),
        (FilterResponse::HighPass, 2.0),
        (FilterResponse::BandPass, 1.0),
    ] {
        let peak = steady_peak(filter::<f64>(response).0, sine(KILOHERTZ));
        near(
            peak,
            want,
            0.01 * want,
            &format!("{response:?} at the cutoff"),
        );
    }
}

#[test]
fn a_fixed_cutoff_passes_or_stops_a_constant_as_its_response_does() {
    let step = sine(Source::Constant(0.5));
    near(
        steady_peak(filter::<f64>(FilterResponse::LowPass).0, step),
        0.5,
        1e-6,
        "a low-pass at DC",
    );
    for response in [FilterResponse::HighPass, FilterResponse::BandPass] {
        near(
            steady_peak(filter::<f64>(response).0, step),
            0.0,
            1e-6,
            &format!("{response:?} at DC"),
        );
    }
}

#[test]
fn a_full_scale_level_moves_the_cutoff_by_the_depth() {
    // A sine of amplitude 1 holds the level at 1 (an attack of 0 and a release of 1 s): with a depth of
    // 12 semitones the cutoff is at 2 kHz and the low-pass of quality 2 has a gain of 2 on a sine at
    // 2 kHz; with no depth the cutoff is at 1 kHz, an octave under, where the gain is
    // 1 / sqrt((1 - 4)^2 + 4 / 4) = 0.3162.
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(12.0));
    near(
        steady_peak(node, sine(TWO_KILOHERTZ)),
        2.0,
        0.03,
        "the cutoff at 2 kHz",
    );
    let fixed = steady_peak(
        filter::<f64>(FilterResponse::LowPass).0,
        sine(TWO_KILOHERTZ),
    );
    near(fixed, 0.3162, 0.005, "the cutoff at 1 kHz");
}

#[test]
fn a_negative_depth_sweeps_the_cutoff_down() {
    // The cutoff of 1 kHz moves to 500 Hz: a sine at 500 Hz has the low-pass's gain of 2.
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(-12.0));
    let source = Source::Sine(500.0 / 48_000.0);
    near(
        steady_peak(node, sine(source)),
        2.0,
        0.03,
        "the cutoff at 500 Hz",
    );
}

#[test]
fn a_base_input_of_plus_one_octave_doubles_the_cutoff() {
    let step = sine(TWO_KILOHERTZ).with_control(0, Source::Constant(1.0));
    let peak = steady_peak(filter::<f64>(FilterResponse::LowPass).0, step);
    near(peak, 2.0, 0.02, "a cutoff at 2 kHz");
}

#[test]
fn a_depth_input_of_plus_twelve_semitones_adds_an_octave_of_depth() {
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(0.0));
    let step = sine(TWO_KILOHERTZ).with_control(1, Source::Constant(12.0));
    near(
        steady_peak(node, step),
        2.0,
        0.03,
        "a depth of 12 semitones",
    );
}

#[test]
fn a_quality_input_of_plus_one_adds_one_to_the_quality() {
    // The quality 2 with an input of +1 is 3: a band-pass of unity gain at its centre is 1 whatever the
    // quality, but a low-pass at its cutoff has a gain of the quality.
    let step = sine(KILOHERTZ).with_control(2, Source::Constant(1.0));
    let peak = steady_peak(filter::<f64>(FilterResponse::LowPass).0, step);
    near(peak, 3.0, 0.03, "a quality of 3");
}

#[test]
fn a_depth_past_the_largest_reads_as_the_largest() {
    let past = Semitones::new(500.0);
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(past);
    let large = steady_peak(node, sine(KILOHERTZ));
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(120.0));
    assert_eq!(
        large.to_bits(),
        steady_peak(node, sine(KILOHERTZ)).to_bits()
    );
}

#[test]
fn the_ports_are_the_signal_the_control_inputs_then_the_output() {
    let (mut node, _) = EnvelopeFilter::<f32>::new(ChannelMap::STEREO, FilterResponse::LowPass);
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    let mut want = vec![ChannelMap::MONO; 6];
    want[0] = ChannelMap::STEREO;
    assert_eq!(maps, want);
    assert_eq!(declaration.audio_outputs().len(), 1);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

/// `loud` blocks of the sine, then `silent` blocks of silence.
fn script(loud: usize, silent: usize, control: Source) -> Vec<Step> {
    let mut script = vec![Step::new(BLOCK, KILOHERTZ, Source::Silence); loud];
    script.extend(vec![Step::new(BLOCK, Source::Silence, control); silent]);
    script
}

#[test]
fn the_filter_is_skipped_once_the_dsp_tail_has_run_out() {
    let silent = 400;
    let (node, _) = filter::<f64>(FilterResponse::LowPass);
    let (skipped, reported) = idle_of(node, SHAPE, &script(8, silent, Source::Silence));
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        tutti_units::SampleRate::HZ_48000,
        FilterResponse::LowPass,
        Samples::new(16),
    )
    .unwrap();
    dsp.retarget(&DspControls {
        base: Hz::new(1_000.0),
        depth: Semitones::new(0.0),
        q: Q::new(2.0).unwrap(),
        times: tutti_units::Ballistics::new(Seconds::new(0.0), Seconds::new(1.0)).unwrap(),
    })
    .unwrap();
    let tail = match dsp.tail(tutti_units::Db::new(-120.0)) {
        tutti_units::Tail::Finite(frames) => frames.get().div_ceil(BLOCK),
        other => panic!("the tail is {other:?}"),
    };
    // A release of 1 s takes 663 000 frames: the filter is not skipped in the silence of the script.
    assert!(tail > silent, "the tail is {tail} blocks");
    assert_eq!((skipped, reported), (0, 0));
}

#[test]
fn a_short_release_has_a_short_tail_and_the_filter_is_skipped_after_it() {
    let silent = 400;
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.release.store(Seconds::new(0.002));
    let (skipped, reported) = idle_of(node, SHAPE, &script(8, silent, Source::Silence));
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        tutti_units::SampleRate::HZ_48000,
        FilterResponse::LowPass,
        Samples::new(16),
    )
    .unwrap();
    dsp.retarget(&DspControls {
        base: Hz::new(1_000.0),
        depth: Semitones::new(0.0),
        q: Q::new(2.0).unwrap(),
        times: tutti_units::Ballistics::new(Seconds::new(0.0), Seconds::new(0.002)).unwrap(),
    })
    .unwrap();
    let tail = match dsp.tail(tutti_units::Db::new(-120.0)) {
        tutti_units::Tail::Finite(frames) => frames.get().div_ceil(BLOCK),
        other => panic!("the tail is {other:?}"),
    };
    assert!(tail < silent, "the tail is {tail} blocks");
    assert_eq!(reported, 1, "one call reports");
    assert!(
        (silent - tail - 1..=silent - tail + 1).contains(&skipped),
        "{skipped} blocks skipped, want {}",
        silent - tail
    );
}

#[test]
fn the_filter_never_reports_idle_while_an_input_has_sound() {
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.release.store(Seconds::new(0.002));
    assert_eq!(
        idle_of(node, SHAPE, &script(1, 400, Source::Noise(0.1))),
        (0, 0)
    );
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.release.store(Seconds::new(0.002));
    let loud = vec![Step::new(BLOCK, Source::Noise(0.5), Source::Silence); 400];
    assert_eq!(idle_of(node, SHAPE, &loud), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest(
        || {
            let (node, controls) =
                EnvelopeFilter::<f32>::new(ChannelMap::STEREO, FilterResponse::BandPass);
            controls.attack.store(Seconds::new(0.002));
            controls.release.store(Seconds::new(0.002));
            // The base is written while the filter is skipped, and the filter ramps to the new
            // cutoff over 16 frames in one that is called through the silence.
            Instance::new(node).with_tweak(move |block| {
                if block == 120 {
                    controls.base.store(Hz::new(2_000.0));
                }
            })
        },
        SHAPE,
        &idle_script(1, 150, 0.5),
    );
    assert!(skipped > 50, "{skipped} blocks skipped");
}
