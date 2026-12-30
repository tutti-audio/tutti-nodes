//! The upward compressor and the upward expander: the static curves, the key, the control inputs
//! and idle.

use crate::support::{
    BLOCK, a_write_as_the_tail_runs_out_is_ramped, amplitude, assert_near, assert_widths_agree,
    block_after_silence, blocks, driven_between_silences, driven_is_the_same_at_every_cut,
    every_check, first_frame_acted_on, honest_idle_skips, idle_of, idle_script,
    input_is_the_moved_cell, played_unwired, skipping_equals_running, sound_between_silences,
    zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_dynamics::{Key, UpwardCompressor, UpwardControls, UpwardExpander};
use tutti_units::{CompressionRatio, Db, Seconds};

const OWN: Shape = Shape::new(1, 6);
const SIDE_CHAIN: Shape = Shape::new(2, 6);

/// The cells at 2:1, an attack of 1 ms, a release of 5 ms, no makeup and a range of 12 dB.
fn set_controls(controls: &UpwardControls, threshold: f64) {
    controls.threshold.store(Db::new(threshold));
    controls.ratio.store(CompressionRatio::new(2.0).unwrap());
    controls.attack.store(Seconds::new(0.001));
    controls.release.store(Seconds::new(0.005));
    controls.makeup.store(Db::new(0.0));
    controls.range.store(Db::new(12.0));
}

/// A mono upward compressor over -40 dB.
fn compressor<F: Float>(key: Key) -> (UpwardCompressor<F>, UpwardControls) {
    let (node, controls) = UpwardCompressor::new(ChannelMap::MONO, key);
    set_controls(&controls, -40.0);
    (node, controls)
}

/// A mono upward expander over -30 dB.
fn expander<F: Float>(key: Key) -> (UpwardExpander<F>, UpwardControls) {
    let (node, controls) = UpwardExpander::new(ChannelMap::MONO, key);
    set_controls(&controls, -30.0);
    (node, controls)
}

fn tweak(controls: &UpwardControls, block: usize) {
    controls
        .threshold
        .store(Db::new(-6.0 * (1 + block % 5) as f64));
    controls
        .ratio
        .store(CompressionRatio::new(1.0 + (block % 4) as f64).unwrap());
    controls
        .attack
        .store(Seconds::new(0.001 * (1 + block % 3) as f64));
    controls
        .release
        .store(Seconds::new(0.001 * (1 + block % 5) as f64));
    controls.makeup.store(Db::new((block % 4) as f64));
    controls.range.store(Db::new(3.0 * (1 + block % 4) as f64));
}

fn moving_compressor<F: Float>(map: ChannelMap, key: Key) -> Instance<F> {
    let (node, controls) = UpwardCompressor::<F>::new(map, key);
    Instance::new(node).with_tweak(move |block| tweak(&controls, block))
}

fn moving_expander<F: Float>(map: ChannelMap, key: Key) -> Instance<F> {
    let (node, controls) = UpwardExpander::<F>::new(map, key);
    Instance::new(node).with_tweak(move |block| tweak(&controls, block))
}

#[test]
fn the_upward_compressor_passes_the_checks() {
    every_check::<f32>(|| moving_compressor(ChannelMap::MONO, Key::Own), OWN);
    every_check::<f64>(
        || moving_compressor(ChannelMap::STEREO, Key::SideChain),
        SIDE_CHAIN,
    );
}

#[test]
fn the_upward_expander_passes_the_checks() {
    every_check::<f32>(
        || moving_expander(ChannelMap::STEREO, Key::SideChain),
        SIDE_CHAIN,
    );
    every_check::<f64>(|| moving_expander(ChannelMap::MONO, Key::Own), OWN);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving_compressor::<f32>(ChannelMap::STEREO, Key::Own),
        || moving_compressor::<f64>(ChannelMap::STEREO, Key::Own),
        OWN,
        1e-4,
    );
    assert_widths_agree(
        || moving_expander::<f32>(ChannelMap::STEREO, Key::Own),
        || moving_expander::<f64>(ChannelMap::STEREO, Key::Own),
        OWN,
        1e-4,
    );
}

/// The last sample of `node` over 96 blocks of 480 frames of `step`.
fn at_rest<F: Float>(node: impl Node<F> + 'static, shape: Shape, step: InputBlock) -> f64 {
    *played_unwired(node, shape, &blocks(96, step))
        .last()
        .unwrap()
}

fn constant(level: f64) -> InputBlock {
    InputBlock::new(480, Source::Constant(amplitude(level)), Source::Silence)
}

#[test]
fn a_level_under_the_threshold_is_lifted_by_the_depth_under_it_times_one_less_the_inverse_ratio() {
    // -60 dB is 20 dB under -40 dB: at 2:1 the lift is 10 dB.
    let got = at_rest(compressor::<f64>(Key::Own).0, OWN, constant(-60.0));
    assert_near(got, amplitude(-60.0 + 10.0), 1e-12, "the lift at -60 dB");
}

#[test]
fn the_upward_compressor_lifts_by_no_more_than_the_range() {
    // -100 dB asks for 30 dB; the range is 12 dB.
    let got = at_rest(compressor::<f64>(Key::Own).0, OWN, constant(-100.0));
    assert_near(got, amplitude(-100.0 + 12.0), 1e-12, "the lift at -100 dB");
}

#[test]
fn a_level_over_the_threshold_passes_through_the_upward_compressor() {
    let got = at_rest(compressor::<f64>(Key::Own).0, OWN, constant(-20.0));
    assert_near(got, amplitude(-20.0), 1e-12, "-20 dB");
}

#[test]
fn a_level_over_the_threshold_is_lifted_by_the_height_over_it_times_ratio_less_one() {
    // -20 dB is 10 dB over -30 dB: at 2:1 the lift is 10 dB.
    let got = at_rest(expander::<f64>(Key::Own).0, OWN, constant(-20.0));
    assert_near(got, amplitude(-20.0 + 10.0), 1e-12, "the lift at -20 dB");
}

#[test]
fn the_upward_expander_lifts_by_no_more_than_the_range() {
    let got = at_rest(expander::<f64>(Key::Own).0, OWN, constant(-6.0));
    assert_near(got, amplitude(-6.0 + 12.0), 1e-12, "the lift at -6 dB");
}

#[test]
fn a_level_under_the_threshold_passes_through_the_upward_expander() {
    let got = at_rest(expander::<f64>(Key::Own).0, OWN, constant(-50.0));
    assert_near(got, amplitude(-50.0), 1e-12, "-50 dB");
}

#[test]
fn a_silent_key_is_lifted_by_the_range_in_an_upward_compressor_and_by_nothing_in_an_expander() {
    // A key with nothing on it is at -144 dB, 104 dB under the threshold of -40 dB: the signal is
    // lifted by the range.
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_signal(1, Source::Silence);
    let got = at_rest(compressor::<f64>(Key::SideChain).0, SIDE_CHAIN, step);
    assert_near(
        got,
        0.1 * amplitude(12.0),
        1e-12,
        "the compressor under a silent key",
    );
    let got = at_rest(expander::<f64>(Key::SideChain).0, SIDE_CHAIN, step);
    assert_near(got, 0.1, 1e-12, "the expander under a silent key");
}

#[test]
fn a_loud_key_lifts_a_quiet_signal_in_an_upward_expander() {
    // The key at -20 dB is 10 dB over -30 dB: a lift of 10 dB on the signal.
    let step = InputBlock::new(480, Source::Constant(0.001), Source::Silence)
        .with_signal(1, Source::Constant(amplitude(-20.0)));
    let got = at_rest(expander::<f64>(Key::SideChain).0, SIDE_CHAIN, step);
    assert_near(
        got,
        0.001 * amplitude(10.0),
        1e-12,
        "the signal under a loud key",
    );
}

#[test]
fn the_ports_are_the_signal_the_key_the_control_inputs_then_the_output() {
    for (key, signals) in [(Key::Own, 1), (Key::SideChain, 2)] {
        let (mut node, _) = UpwardCompressor::<f32>::new(ChannelMap::STEREO, key);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
        let mut want = vec![ChannelMap::MONO; signals + 6];
        want[..signals].fill(ChannelMap::STEREO);
        assert_eq!(maps, want);
        assert_eq!(declaration.audio_outputs().len(), 1);
    }
}

#[test]
fn a_range_input_of_minus_four_db_cuts_the_range_to_eight() {
    let step = constant(-100.0).with_control(5, Source::Constant(-4.0));
    let got = at_rest(compressor::<f64>(Key::Own).0, OWN, step);
    assert_near(got, amplitude(-100.0 + 8.0), 1e-12, "a range of 8 dB");
}

#[test]
fn a_ratio_input_of_plus_one_octave_doubles_the_ratio() {
    // 4:1 at 20 dB under the threshold lifts by 15 dB, under the range of 18 dB.
    let (node, controls) = compressor::<f64>(Key::Own);
    controls.range.store(Db::new(18.0));
    let step = constant(-60.0).with_control(1, Source::Constant(1.0));
    assert_near(
        at_rest(node, OWN, step),
        amplitude(-60.0 + 15.0),
        1e-12,
        "the ratio at 4",
    );
}

#[test]
fn a_makeup_input_of_plus_six_db_multiplies_the_gain_by_ten_to_the_six_over_twenty() {
    let step = constant(-20.0).with_control(4, Source::Constant(6.0));
    let got = at_rest(compressor::<f64>(Key::Own).0, OWN, step);
    assert_near(got, amplitude(-20.0 + 6.0), 1e-12, "a makeup of 6 dB");
}

#[test]
fn a_threshold_input_of_plus_twenty_db_is_a_threshold_of_minus_twenty_db() {
    // -30 dB is 10 dB under -20 dB: a lift of 5 dB.
    let step = constant(-30.0).with_control(0, Source::Constant(20.0));
    let got = at_rest(compressor::<f64>(Key::Own).0, OWN, step);
    assert_near(
        got,
        amplitude(-30.0 + 5.0),
        1e-12,
        "the threshold at -20 dB",
    );
}

#[test]
fn a_non_finite_control_input_moves_nothing() {
    let want = at_rest(compressor::<f64>(Key::Own).0, OWN, constant(-60.0));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let step = InputBlock::new(
            480,
            Source::Constant(amplitude(-60.0)),
            Source::Constant(bad),
        );
        let got = at_rest(compressor::<f64>(Key::Own).0, OWN, step);
        assert_eq!(got.to_bits(), want.to_bits(), "{bad}");
    }
}

/// Sound, `silent` blocks of silence on every input.
fn script(loud: usize, silent: usize, key: Source, control: Source) -> Vec<InputBlock> {
    let mut script = vec![
        InputBlock::new(BLOCK, Source::Constant(0.5), Source::Silence)
            .with_signal(1, Source::Constant(0.5));
        loud
    ];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control)
            .with_signal(1, key);
        silent
    ]);
    script
}

#[test]
fn an_upward_expander_is_skipped_once_its_gain_has_eased_back() {
    // The release and the attack of 5 ms and 1 ms: the slower counts, a time constant of 240 frames.
    // The gain can be 12 dB from rest, the range, which leaves it off by at most 12 ln(10) / 20 =
    // 1.38 of what is left of that distance, 2.8 dB: the count is to 122.8 dB, 240 ln(10^(122.8/20))
    // = 3394 frames and one more, 54 blocks of 64. The silent blocks after the 54th are skipped.
    let (node, _) = expander::<f64>(Key::Own);
    let (skipped, reported) = idle_of(node, OWN, &script(8, 200, Source::Silence, Source::Silence));
    assert_eq!(reported, 1, "one call reports");
    assert!(
        (145..=147).contains(&skipped),
        "{skipped} blocks skipped, want 146"
    );
}

#[test]
fn an_upward_compressor_that_lifts_silence_is_skipped_once_its_gain_is_at_rest() {
    // The curve lifts the level of silence by the range: the gain rests there, which a clear (0 dB)
    // would not leave, so the node reports when the dsp processor says it is at rest.
    let (node, _) = compressor::<f64>(Key::Own);
    let (skipped, reported) = idle_of(node, OWN, &script(8, 400, Source::Silence, Source::Silence));
    assert_eq!(reported, 1, "one call reports");
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn an_upward_compressor_that_leaves_silence_alone_is_skipped() {
    // A ratio of 1 lifts nothing, so the gain rests at 0 dB.
    let (node, controls) = compressor::<f64>(Key::Own);
    controls.ratio.store(CompressionRatio::new(1.0).unwrap());
    let (skipped, reported) = idle_of(node, OWN, &script(8, 200, Source::Silence, Source::Silence));
    assert_eq!(reported, 1);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn an_upward_expander_never_reports_idle_while_an_input_has_sound() {
    let (node, _) = expander::<f64>(Key::SideChain);
    let key = script(1, 300, Source::Noise(0.1), Source::Silence);
    assert_eq!(idle_of(node, SIDE_CHAIN, &key), (0, 0));
    let (node, _) = expander::<f64>(Key::Own);
    let control = script(1, 300, Source::Silence, Source::Noise(0.1));
    assert_eq!(idle_of(node, OWN, &control), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || {
            let (node, controls) = UpwardExpander::<f32>::new(ChannelMap::STEREO, Key::Own);
            set_controls(&controls, -30.0);
            // The makeup is written while the node is skipped, and ramps over 5 ms in one that is
            // called through the silence.
            Instance::new(node).with_tweak(move |block| {
                if block == 80 {
                    controls.makeup.store(Db::new(6.0));
                }
            })
        },
        OWN,
        &idle_script(1, 100, 0.5),
    );
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn an_upward_compressor_that_lifts_silence_gives_the_bits_of_one_that_runs_the_silence() {
    let make = || {
        let (node, controls) = UpwardCompressor::<f32>::new(ChannelMap::STEREO, Key::Own);
        controls.attack.store(Seconds::new(0.005));
        controls.release.store(Seconds::new(0.005));
        Instance::new(node)
    };
    let script = sound_between_silences(BLOCK, 1, 3, 150, 0.5);
    assert!(honest_idle_skips(make, OWN, &script) > 100);
    let skipped = skipping_equals_running(make, OWN, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

/// The level of a constant -50 dB, then of one of -30 dB, in blocks of `first` and `second`
/// frames: the lift of the compressor over -40 dB comes in, then goes.
fn lift_then_loud(first: usize, second: usize) -> Vec<InputBlock> {
    let step = |frames, level| {
        InputBlock::new(frames, Source::Constant(amplitude(level)), Source::Silence)
    };
    vec![step(first, -50.0), step(second, -30.0)]
}

fn own_keyed_compressor<F: Float>() -> Instance<F> {
    Instance::new(compressor::<F>(Key::Own).0)
}

#[test]
fn an_upward_control_input_is_added_to_its_cell_once() {
    let moved = |set: &dyn Fn(&UpwardControls)| {
        let (node, controls) = compressor::<f64>(Key::Own);
        set(&controls);
        Instance::new(node)
    };
    // The lift comes in over the first block; it is still on its way at its end.
    let rising = lift_then_loud(96, 0);
    let falling = lift_then_loud(9_600, 96);
    input_is_the_moved_cell(
        own_keyed_compressor,
        moved(&|c| c.threshold.store(Db::new(-38.0))),
        OWN,
        &rising[..1],
        (0, 2.0),
    );
    input_is_the_moved_cell(
        own_keyed_compressor,
        moved(&|c| c.attack.store(Seconds::new(0.002))),
        OWN,
        &rising[..1],
        (2, 1.0),
    );
    input_is_the_moved_cell(
        own_keyed_compressor,
        moved(&|c| c.release.store(Seconds::new(0.01))),
        OWN,
        &falling,
        (3, 1.0),
    );
    input_is_the_moved_cell(
        own_keyed_compressor,
        moved(&|c| c.makeup.store(Db::new(6.0))),
        OWN,
        &rising[..1],
        (4, 6.0),
    );
}

#[test]
fn an_upward_control_input_acts_at_the_frame_it_moves() {
    // Each input steps by 1 at a frame inside a stretch of the grid, while what it moves is under
    // way: the lift coming in until frame 9600, and going from there.
    let script = lift_then_loud(9_600, 960);
    for (control, at) in [(0, 101), (2, 101), (3, 9_621), (4, 101)] {
        assert_eq!(
            first_frame_acted_on(
                own_keyed_compressor::<f64>,
                OWN,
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
fn zero_and_non_finite_upward_inputs_move_nothing() {
    zero_and_nan_inputs_move_nothing(own_keyed_compressor::<f32>, OWN, Source::Noise(0.5));
}

#[test]
fn a_driven_upward_node_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    driven_is_the_same_at_every_cut(own_keyed_compressor::<f64>, OWN);
    driven_is_the_same_at_every_cut(
        || Instance::new(expander::<f32>(Key::SideChain).0),
        SIDE_CHAIN,
    );
}

#[test]
fn a_driven_upward_compressor_is_skipped_once_it_is_at_rest_again() {
    // The curve lifts silence, so the node reports by the runner's exact rest, after calls whose
    // offsets moved its controls.
    let script = driven_between_silences(OWN, 150);
    assert!(skipping_equals_running(own_keyed_compressor::<f64>, OWN, &script) > 0);
}

#[test]
fn an_expander_makeup_written_as_the_tail_runs_out_is_ramped_before_it_is_skipped() {
    a_write_as_the_tail_runs_out_is_ramped(
        || {
            let (node, controls) = expander::<f64>(Key::Own);
            (Instance::new(node), move || {
                controls.makeup.store(Db::new(12.0));
            })
        },
        OWN,
    );
}

#[test]
fn an_upward_compressor_added_late_is_not_lifted_at_once() {
    let quiet = [0.001; BLOCK];
    let [added, silent] = [48_000, 0].map(|first| {
        block_after_silence::<7>(&mut compressor::<f32>(Key::Own).0, first, 48_000, &quiet)
    });
    assert!(added[0] < 0.0011, "added with its lift: {}", added[0]);
    assert!(silent[0] > 0.002, "no lift after silence: {}", silent[0]);
}
