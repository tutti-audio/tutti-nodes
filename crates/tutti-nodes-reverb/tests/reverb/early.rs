//! The early reflections: each tap at its stated frame and gain, the width of the output, the input
//! mean, the checks every node passes and idle.

use crate::support::{BLOCK, assert_near, channel, played};
use tutti_buffers::{ChannelIndex, ChannelMap, Float, MaxBlock};
use tutti_dsp_reverb::Tap;
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_reverb::EarlyReflections;
use tutti_units::{Gain, SampleRate, SampleSpan, Samples};

/// One signal input and no control input.
const SHAPE: Shape = Shape::new(1, 0);

fn tap(delay: f64, gain: f64, channel: usize) -> Tap {
    Tap {
        delay: SampleSpan::new(delay).unwrap(),
        gain: Gain::new(gain),
        channel: ChannelIndex::new(channel).unwrap(),
    }
}

/// The taps of the figures: two on channel 0, one of them between two frames, and one on channel 1.
fn taps() -> [Tap; 3] {
    [
        tap(100.0, 0.5, 0),
        tap(250.25, -0.25, 0),
        tap(300.0, 0.75, 1),
    ]
}

/// The two output channels over `blocks` blocks of `signal` on a signal of `map`.
fn response(map: ChannelMap, signal: Source, blocks: usize) -> Vec<Vec<f64>> {
    let node = EarlyReflections::<f64>::new(map, &taps()).unwrap();
    let steps = vec![InputBlock::new(BLOCK, signal, Source::Silence); blocks];
    let out = played(Instance::new(node), SHAPE, &steps);
    (0..2).map(|c| channel(&out, BLOCK, 2, c)).collect()
}

#[test]
fn the_ports_are_the_signal_then_the_output_of_the_width_the_taps_feed() {
    let node = EarlyReflections::<f32>::new(ChannelMap::STEREO, &taps());
    let (declaration, _) = prepare_alone(&mut node.unwrap(), &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::STEREO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    let one = EarlyReflections::<f32>::new(ChannelMap::MONO, &[tap(10.0, 1.0, 0)]).unwrap();
    let (declaration, _) = prepare_alone(&mut { one }, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.audio_outputs().len(), 1);
    let (_, map) = declaration.audio_outputs().iter().next().unwrap();
    assert_eq!(map.channels().count(), 1);
}

#[test]
fn the_reflections_are_not_latency() {
    let mut node = EarlyReflections::<f32>::new(ChannelMap::MONO, &taps()).unwrap();
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn an_impulse_comes_out_at_each_tap_with_its_gain_and_nowhere_else() {
    let out = response(ChannelMap::MONO, Source::Impulse(0), 8);
    assert_near(out[0][100], 0.5, 1e-15, "the tap at 100");
    assert_near(out[1][300], 0.75, 1e-15, "the tap at 300");
    // A delay of 250.25 puts `g (1 - 0.25)` at 250 and `g 0.25` at 251.
    assert_near(
        out[0][250],
        -0.25 * 0.75,
        1e-15,
        "the tap at 250.25, whole part",
    );
    assert_near(
        out[0][251],
        -0.25 * 0.25,
        1e-15,
        "the tap at 250.25, next frame",
    );
    let heard = |c: usize| out[c].iter().filter(|&&y| y != 0.0).count();
    assert_eq!((heard(0), heard(1)), (3, 1), "no sample but the taps'");
}

#[test]
fn the_input_is_the_mean_of_its_channels() {
    // An impulse on the right channel of a stereo input only, comes out at half its gain.
    let out = response(ChannelMap::STEREO, Source::ImpulseOn(1, 0), 8);
    assert_near(out[0][100], 0.25, 1e-15, "the tap at 100");
    assert_near(out[1][300], 0.375, 1e-15, "the tap at 300");
}

#[test]
fn a_tap_at_a_delay_of_zero_is_the_direct_sound() {
    let node = EarlyReflections::<f64>::new(ChannelMap::MONO, &[tap(0.0, 0.5, 0)]).unwrap();
    let steps = vec![InputBlock::new(BLOCK, Source::Impulse(5), Source::Silence); 2];
    let out = played(Instance::new(node), SHAPE, &steps);
    assert_near(out[5], 0.5, 1e-15, "the direct tap");
}

#[test]
fn a_tap_that_the_dsp_refuses_is_refused_when_the_node_is_built() {
    let bad = tap(10.0, f64::NAN, 0);
    assert!(EarlyReflections::<f32>::new(ChannelMap::MONO, &[bad]).is_err());
}

fn every_check<F: Float>(map: ChannelMap) {
    // The taps are the node's own figure, and no control input exists, so neither the latency check
    // nor the check of a silent control input is one of them.
    let config = RenderConfig::default();
    let make = || Instance::new(EarlyReflections::<F>::new(map, &taps()).unwrap());
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_reflections_pass_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_reflections_pass_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_reflections_pass_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_reflections_pass_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_reflections_pass_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        let make =
            || Instance::new(EarlyReflections::<f32>::new(ChannelMap::MONO, &taps()).unwrap());
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    }
}

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        || Instance::new(EarlyReflections::<f32>::new(ChannelMap::STEREO, &taps()).unwrap()),
        || Instance::new(EarlyReflections::<f64>::new(ChannelMap::STEREO, &taps()).unwrap()),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

/// An impulse at the first frame, then `silent` blocks of silence.
fn ring_script(silent: usize) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    script
}

#[test]
fn the_reflections_report_idle_once_the_last_tap_has_passed_and_not_before() {
    // The last tap is at 300.0 and the delay at 250.25 reads up to frame 251; the tail is 301 frames
    // (the dsp's `tail`: the longest delay rounded up, and one frame more), so the fifth silent
    // block of 64 (320 frames) is the first to cover it, and the node is skipped from the sixth.
    let node = EarlyReflections::<f64>::new(ChannelMap::MONO, &taps()).unwrap();
    let silent = 40;
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(silent),
    );
    assert_eq!((rendered.reported, rendered.skipped), (1, silent - 5));
}

#[test]
fn a_reflection_never_reports_idle_while_its_input_has_sound() {
    let node = EarlyReflections::<f64>::new(ChannelMap::MONO, &taps()).unwrap();
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 100];
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &all_loud,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(40));
    steps.extend(sound(3));
    steps.extend(silence(40));
    for map in [ChannelMap::STEREO, ChannelMap::MONO] {
        let summary = idle_is_honest(
            || Instance::new(EarlyReflections::<f32>::new(map, &taps()).unwrap()),
            SHAPE,
            RenderConfig::default(),
            &steps,
        )
        .unwrap();
        assert!(
            summary.skipped > 50,
            "skipped in {} blocks",
            summary.skipped
        );
    }
}
