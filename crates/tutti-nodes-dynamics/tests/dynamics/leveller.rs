//! The leveller: the loudness it levels to, the range and the gate, the times, the control inputs
//! and idle.

use crate::support::{
    BLOCK, amplitude, assert_near, assert_widths_agree, blocks, driven_between_silences,
    driven_is_the_same_at_every_cut, every_check, first_frame_acted_on, honest_idle_skips, idle_of,
    idle_script, input_is_the_moved_cell, played, skipping_equals_running, sound_between_silences,
    zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_dynamics::{ChannelWeight, ChannelWeights};
use tutti_graph_contract::{
    Calls, InputBlock, Instance, Shape, Source, first_call_equals_silence_before, render,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_dynamics::{Leveller, LevellerControls};
use tutti_units::{Db, Seconds};

const SHAPE: Shape = Shape::new(1, 6);

/// A sine of amplitude 1 at 1 kHz at the rate of the tests: a mono loudness of
/// `20 log10(1) - 3.01 = -3.01` LKFS, as the K-weighting is unity at 1 kHz.
const SINE: Source = Source::Sine(1_000.0 / 48_000.0);

/// The loudness of that sine, in LKFS: 10 log10 of half its power, the K-weighting being unity there.
const LOUDNESS: f64 = -3.0103;

/// A mono leveller with the times of 50 ms, and its cells.
fn leveller<F: Float>(
    target: f64,
    boost: f64,
    cut: f64,
    gate: f64,
) -> (Leveller<F>, LevellerControls) {
    let (node, controls) = Leveller::new(ChannelMap::MONO);
    controls.target.store(Db::new(target));
    controls.max_boost.store(Db::new(boost));
    controls.max_cut.store(Db::new(cut));
    controls.gate.store(Db::new(gate));
    controls.attack.store(Seconds::new(0.05));
    controls.release.store(Seconds::new(0.05));
    (node, controls)
}

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Leveller::<F>::new(map);
    Instance::new(node).with_tweak(move |block| {
        controls.target.store(Db::new(-23.0 + (block % 5) as f64));
        controls.max_boost.store(Db::new(3.0 * (block % 4) as f64));
        controls
            .max_cut
            .store(Db::new(3.0 * (1 + block % 4) as f64));
        controls.gate.store(Db::new(-50.0 + (block % 3) as f64));
        controls
            .attack
            .store(Seconds::new(0.05 * (1 + block % 3) as f64));
        controls
            .release
            .store(Seconds::new(0.05 * (1 + block % 2) as f64));
    })
}

#[test]
fn the_leveller_passes_the_checks() {
    every_check::<f32>(|| moving(ChannelMap::MONO), SHAPE);
    every_check::<f64>(|| moving(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        1e-3,
    );
}

/// The peak of the last 480 frames of `leveller` over `seconds` seconds of the sine.
fn steady_peak(node: impl Node<f64> + 'static, seconds: usize) -> f64 {
    let script = blocks(100 * seconds, InputBlock::new(480, SINE, Source::Silence));
    let out = played(node, SHAPE, &script);
    out[out.len() - 480..]
        .iter()
        .fold(0.0, |peak, x: &f64| peak.max(x.abs()))
}

#[test]
fn a_programme_is_levelled_to_the_target_loudness() {
    // A sine of -3.01 LKFS to a target of -23 LKFS needs 19.99 dB of cut, within the 30 dB allowed:
    // the output is a sine of amplitude 10^((-23 + 3.0103) / 20) = 0.1002.
    let peak = steady_peak(leveller::<f64>(-23.0, 12.0, 30.0, -50.0).0, 8);
    assert_near(
        peak,
        amplitude(-23.0 - LOUDNESS),
        0.002 * amplitude(-23.0 - LOUDNESS),
        "the levelled amplitude",
    );
}

#[test]
fn a_programme_under_the_target_is_boosted_to_it() {
    // A target of +5 LKFS needs 8.01 dB of boost, within 12 dB: the output amplitude is 10^(8.01/20).
    let peak = steady_peak(leveller::<f64>(5.0, 12.0, 12.0, -50.0).0, 8);
    assert_near(
        peak,
        amplitude(5.0 - LOUDNESS),
        0.005 * amplitude(5.0 - LOUDNESS),
        "the boosted amplitude",
    );
}

#[test]
fn the_cut_is_limited_to_max_cut() {
    let peak = steady_peak(leveller::<f64>(-23.0, 12.0, 6.0, -50.0).0, 8);
    assert_near(peak, amplitude(-6.0), 1e-6, "a cut of 6 dB");
}

#[test]
fn the_boost_is_limited_to_max_boost() {
    let peak = steady_peak(leveller::<f64>(5.0, 3.0, 12.0, -50.0).0, 8);
    assert_near(peak, amplitude(3.0), 1e-6, "a boost of 3 dB");
}

#[test]
fn a_programme_under_the_gate_is_not_boosted() {
    // The sine's loudness of -3.01 LKFS is under a gate of 0 LKFS: the gain does not rise from 0 dB.
    let peak = steady_peak(leveller::<f64>(5.0, 12.0, 12.0, 0.0).0, 4);
    assert_near(peak, 1.0, 1e-12, "the programme under the gate");
}

/// The gain, in dB, applied at frame `frame` of `out` to the sine, read where the sine is large.
fn gain_at(out: &[f64], frame: usize) -> (usize, f64) {
    let at = (frame..)
        .find(|&n| SINE.sample_at(0, 0, n as u64).abs() > 0.9)
        .unwrap();
    (
        at,
        20.0 * (out[at] / SINE.sample_at(0, 0, at as u64)).abs().log10(),
    )
}

#[test]
fn the_gain_falls_with_the_attack_time_constant_from_the_first_reading() {
    // The first hop of 100 ms, 4800 frames, reads a programme louder than the target by more than the
    // cut of 6 dB, so the aim is -6 dB from frame 4800 and the gain falls toward it with the attack of
    // 50 ms, 2400 frames: -6 (1 - exp(-(k + 1) / 2400)) dB at frame 4800 + k.
    let script = blocks(20, InputBlock::new(480, SINE, Source::Silence));
    let out = played(leveller::<f64>(-23.0, 12.0, 6.0, -50.0).0, SHAPE, &script);
    let (at, got) = gain_at(&out, 4_800 + 2_400);
    let k = (at - 4_800) as f64;
    let want = -6.0 * (1.0 - (-(k + 1.0) / 2_400.0).exp());
    assert_near(
        got,
        want,
        1e-6,
        "the gain one attack constant after the first reading",
    );
    let (at, got) = gain_at(&out, 4_000);
    assert!(at < 4_800);
    assert_near(got, 0.0, 1e-9, "the gain before the first reading");
}

#[test]
fn the_gain_rises_with_the_release_time_constant() {
    // A target of +5 LKFS aims at +3 dB (the boost): the gain rises toward it with the release of
    // 20 ms, 960 frames, from frame 4800.
    let script = blocks(20, InputBlock::new(480, SINE, Source::Silence));
    let (node, controls) = leveller::<f64>(5.0, 3.0, 12.0, -50.0);
    controls.release.store(Seconds::new(0.02));
    let out = played(node, SHAPE, &script);
    let (at, got) = gain_at(&out, 4_800 + 960);
    let k = (at - 4_800) as f64;
    let want = 3.0 * (1.0 - (-(k + 1.0) / 960.0).exp());
    assert_near(
        got,
        want,
        1e-6,
        "the gain one release constant after the first reading",
    );
}

#[test]
fn an_attack_input_of_plus_one_octave_doubles_the_attack_time() {
    let step = InputBlock::new(480, SINE, Source::Silence).with_control(4, Source::Constant(1.0));
    let out = played(
        leveller::<f64>(-23.0, 12.0, 6.0, -50.0).0,
        SHAPE,
        &blocks(40, step),
    );
    let (at, got) = gain_at(&out, 4_800 + 4_800);
    let k = (at - 4_800) as f64;
    let want = -6.0 * (1.0 - (-(k + 1.0) / 4_800.0).exp());
    assert_near(got, want, 1e-6, "an attack of 100 ms");
}

#[test]
fn a_cut_input_of_plus_six_db_allows_six_db_more_cut() {
    let step = InputBlock::new(480, SINE, Source::Silence).with_control(2, Source::Constant(6.0));
    let out = played(
        leveller::<f64>(-23.0, 12.0, 6.0, -50.0).0,
        SHAPE,
        &blocks(800, step),
    );
    assert_near(
        out[out.len() - 480..]
            .iter()
            .fold(0.0, |p: f64, x| p.max(x.abs())),
        amplitude(-12.0),
        1e-6,
        "a cut of 12 dB",
    );
}

#[test]
fn a_boost_input_and_a_target_input_move_their_controls_in_db() {
    // A target of -23 LKFS with an input of +28 is +5: 8.01 dB of boost wanted, 3 allowed by a boost of
    // 0 dB with an input of +3.
    let step = InputBlock::new(480, SINE, Source::Silence)
        .with_control(0, Source::Constant(28.0))
        .with_control(1, Source::Constant(3.0));
    let out = played(
        leveller::<f64>(-23.0, 0.0, 12.0, -50.0).0,
        SHAPE,
        &blocks(800, step),
    );
    assert_near(
        out[out.len() - 480..]
            .iter()
            .fold(0.0, |p: f64, x| p.max(x.abs())),
        amplitude(3.0),
        1e-6,
        "a boost of 3 dB",
    );
}

#[test]
fn a_discrete_map_has_no_weights_unless_they_are_given() {
    let map = ChannelMap::Discrete(ChannelCount::STEREO);
    let (mut node, _) = Leveller::<f32>::new(map);
    assert!(prepare_alone(&mut node, &RenderConfig::default()).is_err());
    let weights = ChannelWeights::new([ChannelWeight::Unity, ChannelWeight::Unity]).unwrap();
    let (mut node, _) = Leveller::<f32>::with_weights(map, weights);
    assert!(prepare_alone(&mut node, &RenderConfig::default()).is_ok());
}

#[test]
fn weights_of_another_count_than_the_channels_are_refused() {
    let weights = ChannelWeights::new([ChannelWeight::Unity]).unwrap();
    let (mut node, _) = Leveller::<f32>::with_weights(ChannelMap::STEREO, weights);
    assert!(prepare_alone(&mut node, &RenderConfig::default()).is_err());
}

#[test]
fn the_ports_are_the_signal_the_control_inputs_then_the_output() {
    let (mut node, _) = Leveller::<f32>::new(ChannelMap::STEREO);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    let mut want = vec![ChannelMap::MONO; 7];
    want[0] = ChannelMap::STEREO;
    assert_eq!(maps, want);
    assert_eq!(declaration.audio_outputs().len(), 1);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

/// `loud` blocks of noise, then `silent` blocks of silence.
fn script(loud: usize, silent: usize, control: Source) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control);
        silent
    ]);
    script
}

#[test]
fn a_leveller_whose_range_is_zero_is_skipped_once_its_window_has_emptied() {
    // The gain stays at 0 dB with no boost and no cut. The window of 3 s and one hop, 31 hops of 4800
    // frames, is 148 800 frames: 2325 blocks of 64. The 2 600 silent blocks after the 2325th are
    // skipped.
    let (node, _) = leveller::<f64>(-23.0, 0.0, 0.0, -50.0);
    let (skipped, reported) = idle_of(node, SHAPE, &script(8, 2_600, Source::Silence));
    assert_eq!(reported, 1, "one call reports");
    assert!(
        (274..=276).contains(&skipped),
        "{skipped} blocks skipped, want 275"
    );
}

/// A leveller of `F` that cut a programme of 400 blocks, then 3 600 blocks of silence: the blocks it
/// reports before it is at rest, and the blocks skipped.
fn cut_then_silence<F: Float>() -> (usize, usize) {
    let (node, _) = leveller::<F>(-23.0, 12.0, 12.0, -50.0);
    idle_of(node, SHAPE, &script(400, 3_600, Source::Silence))
}

#[test]
fn a_leveller_that_cut_the_programme_is_skipped_once_it_is_at_rest_in_both_widths() {
    // The gain stays cut through the silence that follows, where a clear would put it at 0 dB: the
    // node reports once the runner says it is at rest, and keeps the cut. The `f32` runner comes
    // to rest too, in about 3.2 s (about 2 400 blocks of 64 frames at 48 kHz).
    for (skipped, reported) in [cut_then_silence::<f64>(), cut_then_silence::<f32>()] {
        assert_eq!(reported, 1, "one call reports");
        assert!(
            (1..=3_600 - 2_325).contains(&skipped),
            "{skipped} blocks skipped, want between 1 and {}",
            3_600 - 2_325
        );
    }
}

#[test]
fn a_leveller_never_reports_idle_while_an_input_has_sound() {
    let (node, _) = leveller::<f64>(-23.0, 0.0, 0.0, -50.0);
    assert_eq!(
        idle_of(node, SHAPE, &script(1, 2_600, Source::Noise(0.1))),
        (0, 0)
    );
    let (node, _) = leveller::<f64>(-23.0, 0.0, 0.0, -50.0);
    let loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 2_600];
    assert_eq!(idle_of(node, SHAPE, &loud), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || {
            let (node, _) = leveller::<f32>(-23.0, 0.0, 0.0, -50.0);
            Instance::new(node)
        },
        SHAPE,
        &idle_script(1, 2_500, 0.5),
    );
    assert!(skipped > 500, "{skipped} blocks skipped");
}

#[test]
fn a_cut_that_the_silence_keeps_gives_the_same_bits_when_the_leveller_is_skipped() {
    // The programme of the script is cut by 12 dB, and the cut is still there when the sound
    // returns, in the leveller that was skipped and in the one that ran the silence; the hop of the
    // window falls where running the silence puts it.
    fn leveller_instance<F: Float>() -> Instance<F> {
        let (node, _) = leveller::<F>(-23.0, 12.0, 12.0, -50.0);
        Instance::new(node)
    }
    let script = sound_between_silences(BLOCK, 1, 400, 3_600, 0.5);
    assert!(honest_idle_skips(leveller_instance::<f64>, SHAPE, &script) > 100);
    let skipped = skipping_equals_running(leveller_instance::<f64>, SHAPE, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
    assert!(honest_idle_skips(leveller_instance::<f32>, SHAPE, &script) > 100);
    let skipped = skipping_equals_running(leveller_instance::<f32>, SHAPE, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn a_leveller_first_called_mid_stream_completes_its_hops_on_the_graphs_grid() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(leveller::<f64>(-23.0, 12.0, 12.0, -50.0).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

/// A leveller at -6 LKFS, up to 12 dB either way, a gate at -50 LKFS and times of 50 ms.
fn level_to_minus_6<F: Float>() -> Instance<F> {
    Instance::new(leveller::<F>(-6.0, 12.0, 12.0, -50.0).0)
}

/// `frames` frames of the sine at `amplitude`.
fn sine(frames: usize, amplitude: f64) -> Vec<InputBlock> {
    let cycles = 1_000.0 / 48_000.0;
    let signal = if amplitude == 1.0 {
        Source::Sine(cycles)
    } else {
        Source::Noise(amplitude)
    };
    vec![InputBlock::new(frames, signal, Source::Silence)]
}

#[test]
fn a_leveller_control_input_is_added_to_its_cell_once() {
    // The last sample is taken while the gain is on its way, a time constant or two after the
    // first hop.
    let moved = |target: f64, boost: f64, cut: f64, gate: f64, attack: f64, release: f64| {
        let (node, controls) = leveller::<f64>(target, boost, cut, gate);
        controls.attack.store(Seconds::new(attack));
        controls.release.store(Seconds::new(release));
        Instance::new(node)
    };
    // The loud sine is cut to -6 LKFS, about -3 dB; the quiet noise is boosted to the 12 dB of
    // its range.
    let cut = sine(9_600, 1.0);
    let boost = sine(9_600, 0.01);
    let cases = [
        (moved(-8.0, 12.0, 12.0, -50.0, 0.05, 0.05), &cut, (0, -2.0)),
        (moved(-6.0, 9.0, 12.0, -50.0, 0.05, 0.05), &boost, (1, -3.0)),
        (moved(-6.0, 12.0, 2.0, -50.0, 0.05, 0.05), &cut, (2, -10.0)),
        (moved(-6.0, 12.0, 12.0, 0.0, 0.05, 0.05), &boost, (3, 50.0)),
        (moved(-6.0, 12.0, 12.0, -50.0, 0.1, 0.05), &cut, (4, 1.0)),
        (moved(-6.0, 12.0, 12.0, -50.0, 0.05, 0.1), &boost, (5, 1.0)),
    ];
    for (moved, script, input) in cases {
        input_is_the_moved_cell(level_to_minus_6, moved, SHAPE, script, input);
    }
}

#[test]
fn a_leveller_control_input_acts_at_the_frame_it_moves() {
    // Frame 5001 is inside a stretch of the grid, just after the first hop of 4800 frames, so the
    // gain is on its way: down for the loud sine and up for the quiet noise.
    let cases = [(sine(9_600, 1.0), [0, 4]), (sine(9_600, 0.01), [1, 5])];
    for (script, controls) in cases {
        for control in controls {
            assert_eq!(
                first_frame_acted_on(
                    level_to_minus_6::<f64>,
                    SHAPE,
                    &script,
                    control,
                    Source::Step(5_001)
                ),
                Some(5_001),
                "input {control}"
            );
        }
    }
    // A cut of 2 dB, short of the sine's, moves with its input. So does a gate raised from just
    // under the programme to over it, which stops the gain rising to a target over the sine's
    // loudness.
    let short = || Instance::new(leveller::<f64>(-6.0, 12.0, 2.0, -50.0).0);
    assert_eq!(
        first_frame_acted_on(short, SHAPE, &sine(9_600, 1.0), 2, Source::Step(5_001)),
        Some(5_001),
    );
    let gated = || Instance::new(leveller::<f64>(0.0, 12.0, 12.0, -3.5).0);
    assert_eq!(
        first_frame_acted_on(gated, SHAPE, &sine(9_600, 1.0), 3, Source::Step(5_001)),
        Some(5_001),
    );
}

#[test]
fn zero_and_non_finite_leveller_inputs_move_nothing() {
    zero_and_nan_inputs_move_nothing(level_to_minus_6::<f32>, SHAPE, Source::Noise(0.5));
}

#[test]
fn a_driven_leveller_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    driven_is_the_same_at_every_cut(level_to_minus_6::<f64>, SHAPE);
}

#[test]
fn a_driven_leveller_is_skipped_once_its_window_has_emptied_and_its_reports_are_honest() {
    let script = driven_between_silences(SHAPE, 3_600);
    assert!(honest_idle_skips(level_to_minus_6::<f64>, SHAPE, &script) > 0);
}

/// What comes back after a long silence, from a node called as the graph calls it, is what comes
/// back from one called every block.
fn a_long_silence_skipped<F: Float>() {
    let blocks = |n: usize, source| vec![InputBlock::new(BLOCK, source, Source::Silence); n];
    // Under a tenth of a second of quiet noise, 5 s of silence, the noise again.
    let mut script = blocks(4, Source::Noise(0.01));
    script.extend(blocks(4_000, Source::Silence));
    script.extend(blocks(1_000, Source::Noise(0.01)));
    let played = |calls| {
        let (node, _controls) = Leveller::<F>::new(ChannelMap::MONO);
        render(
            Instance::new(node),
            SHAPE,
            RenderConfig::default(),
            &script,
            calls,
        )
        .expect("the node renders")
    };
    let (every, graph) = (played(Calls::EveryBlock), played(Calls::AsAGraph));
    assert!(graph.skipped > 0, "the leveller was never skipped");
    let (every, graph) = (every.blocks.concat(), graph.blocks.concat());
    let at = every.iter().zip(&graph).position(|(a, b)| a != b);
    assert_eq!(at, None, "the skipped leveller plays something else");
}

#[test]
fn a_leveller_skipped_through_a_silence_plays_as_one_called_all_along() {
    a_long_silence_skipped::<f32>();
    a_long_silence_skipped::<f64>();
}
