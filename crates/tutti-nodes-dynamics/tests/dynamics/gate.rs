//! The gate and the expander: the closed gain, the hold, the expander's curve, the key, the control
//! inputs and idle.

use crate::support::{
    BLOCK, a_write_as_the_tail_runs_out_is_ramped, amplitude, assert_alike, assert_near,
    assert_widths_agree, bits, block_after_silence, blocks, driven_between_silences,
    driven_is_the_same_at_every_cut, every_check, first_frame_acted_on, honest_idle_skips, idle_of,
    idle_script, input_is_the_moved_cell, played, played_unwired, skipping_equals_running,
    sound_between_silences, to_decibels, zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_dynamics::{Expander, Gate, GateControls, Key};
use tutti_units::{CompressionRatio, Db, Seconds};

const OWN: Shape = Shape::new(1, 5);
const SIDE_CHAIN: Shape = Shape::new(2, 5);
const EXPANDER: Shape = Shape::new(1, 6);
const EXPANDER_SIDE_CHAIN: Shape = Shape::new(2, 6);

/// A mono gate at -40 dB, an attack of 1 ms, a release of 5 ms, a hold of 10 ms and a range of
/// -30 dB, and its cells.
fn gate<F: Float>(key: Key) -> (Gate<F>, GateControls) {
    let (node, controls) = Gate::new(ChannelMap::MONO, key);
    controls.threshold.store(Db::new(-40.0));
    controls.attack.store(Seconds::new(0.001));
    controls.release.store(Seconds::new(0.005));
    controls.hold.store(Seconds::new(0.01));
    controls.range.store(Db::new(-30.0));
    (node, controls)
}

/// A mono expander at -40 dB, 2:1 and the gate's times and range.
fn expander<F: Float>(key: Key) -> Expander<F> {
    let (node, controls) = Expander::new(ChannelMap::MONO, key);
    controls.threshold.store(Db::new(-40.0));
    controls.ratio.store(CompressionRatio::new(2.0).unwrap());
    controls.attack.store(Seconds::new(0.001));
    controls.release.store(Seconds::new(0.005));
    controls.hold.store(Seconds::new(0.01));
    controls.range.store(Db::new(-30.0));
    node
}

/// A gate whose cells move to new values before every block.
fn moving_gate<F: Float>(map: ChannelMap, key: Key) -> Instance<F> {
    let (node, controls) = Gate::<F>::new(map, key);
    Instance::new(node).with_tweak(move |block| {
        controls
            .threshold
            .store(Db::new(-6.0 * (1 + block % 5) as f64));
        controls
            .attack
            .store(Seconds::new(0.001 * (1 + block % 3) as f64));
        controls
            .release
            .store(Seconds::new(0.001 * (1 + block % 5) as f64));
        controls
            .hold
            .store(Seconds::new(0.001 * (block % 4) as f64));
        controls
            .range
            .store(Db::new(-10.0 * (1 + block % 4) as f64));
    })
}

fn moving_expander<F: Float>(map: ChannelMap, key: Key) -> Instance<F> {
    let (node, controls) = Expander::<F>::new(map, key);
    Instance::new(node).with_tweak(move |block| {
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
        controls
            .hold
            .store(Seconds::new(0.001 * (block % 4) as f64));
        controls
            .range
            .store(Db::new(-10.0 * (1 + block % 4) as f64));
    })
}

#[test]
fn the_gate_passes_the_checks_on_its_own_signal_and_with_a_side_chain() {
    every_check::<f32>(|| moving_gate(ChannelMap::MONO, Key::Own), OWN);
    every_check::<f64>(|| moving_gate(ChannelMap::STEREO, Key::Own), OWN);
    every_check::<f32>(
        || moving_gate(ChannelMap::STEREO, Key::SideChain),
        SIDE_CHAIN,
    );
    every_check::<f64>(|| moving_gate(ChannelMap::MONO, Key::SideChain), SIDE_CHAIN);
}

#[test]
fn the_expander_passes_the_checks_on_its_own_signal_and_with_a_side_chain() {
    every_check::<f32>(|| moving_expander(ChannelMap::MONO, Key::Own), EXPANDER);
    every_check::<f64>(
        || moving_expander(ChannelMap::STEREO, Key::SideChain),
        EXPANDER_SIDE_CHAIN,
    );
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving_gate::<f32>(ChannelMap::STEREO, Key::Own),
        || moving_gate::<f64>(ChannelMap::STEREO, Key::Own),
        OWN,
        1e-5,
    );
    assert_widths_agree(
        || moving_expander::<f32>(ChannelMap::STEREO, Key::SideChain),
        || moving_expander::<f64>(ChannelMap::STEREO, Key::SideChain),
        EXPANDER_SIDE_CHAIN,
        1e-5,
    );
}

/// The last sample of `node` over 96 blocks of 480 frames of `step`.
fn at_rest<F: Float>(node: impl Node<F> + 'static, shape: Shape, step: InputBlock) -> f64 {
    *played_unwired(node, shape, &blocks(96, step))
        .last()
        .unwrap()
}

#[test]
fn a_key_under_the_threshold_closes_the_gate_to_its_range() {
    // A constant 0.001 is -60 dB, under the threshold of -40 dB: the closed gate's gain is the range,
    // -30 dB.
    let step = InputBlock::new(480, Source::Constant(0.001), Source::Silence);
    let got = at_rest(gate::<f64>(Key::Own).0, OWN, step);
    assert_near(got, 0.001 * amplitude(-30.0), 1e-12, "the closed gate");
}

#[test]
fn a_key_over_the_threshold_opens_the_gate_to_unity() {
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence);
    let got = at_rest(gate::<f64>(Key::Own).0, OWN, step);
    assert_near(got, 0.1, 1e-12, "the open gate");
}

#[test]
fn the_gate_stays_open_for_the_hold_after_the_key_falls() {
    // The key is 0.5 for 12 blocks of 480 frames, then silence over a signal of 1.0. The hold of 10 ms
    // is 480 frames: the gain is 1 for the 480 frames after the key falls and starts to fall at the
    // next one.
    let open = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Constant(0.5));
    let closed = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Silence);
    let mut script = blocks(12, open);
    script.extend(blocks(2, closed));
    let out = played_unwired(gate::<f64>(Key::SideChain).0, SIDE_CHAIN, &script);
    let fall = 12 * 480;
    assert_near(out[fall - 1], 1.0, 1e-12, "the last frame of the key");
    assert_near(out[fall + 479], 1.0, 1e-12, "the last frame of the hold");
    assert!(out[fall + 480] < 1.0 - 1e-4, "{}", out[fall + 480]);
    // 480 frames of release at 240 frames of time constant: the open fraction is 1/e of what it was
    // after 240 frames.
    let open_fraction = |n: usize| (out[n] - amplitude(-30.0)) / (1.0 - amplitude(-30.0));
    assert_near(
        open_fraction(fall + 480 + 239),
        (-1.0f64).exp(),
        1e-3,
        "the open fraction one release time constant after the hold",
    );
}

#[test]
fn the_expander_turns_a_level_under_the_threshold_down_by_ratio_less_one_per_db() {
    // A constant 0.00316 is -50 dB, 10 dB under the threshold of -40 dB: at 2:1 the gain is -10 dB.
    let level = amplitude(-50.0);
    let step = InputBlock::new(480, Source::Constant(level), Source::Silence);
    let got = at_rest(expander::<f64>(Key::Own), EXPANDER, step);
    let cut = (2.0 - 1.0) * (-40.0 - to_decibels(level));
    assert_near(
        got,
        level * amplitude(-cut),
        1e-12,
        "the expander at -50 dB",
    );
}

#[test]
fn the_expander_stops_at_its_range() {
    // -70 dB is 30 dB under the threshold: 2:1 asks for -30 dB; -75 dB asks for -35 dB, past the range
    // of -30 dB.
    let level = amplitude(-75.0);
    let step = InputBlock::new(480, Source::Constant(level), Source::Silence);
    let got = at_rest(expander::<f64>(Key::Own), EXPANDER, step);
    assert_near(
        got,
        level * amplitude(-30.0),
        1e-12,
        "the expander at its range",
    );
}

#[test]
fn a_loud_key_opens_a_quiet_signal_and_a_silent_key_closes_a_loud_one() {
    let loud_key = InputBlock::new(480, Source::Constant(0.001), Source::Silence)
        .with_signal(1, Source::Constant(0.5));
    assert_near(
        at_rest(gate::<f64>(Key::SideChain).0, SIDE_CHAIN, loud_key),
        0.001,
        1e-12,
        "a quiet signal under a loud key",
    );
    let silent_key = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_signal(1, Source::Silence);
    assert_near(
        at_rest(gate::<f64>(Key::SideChain).0, SIDE_CHAIN, silent_key),
        0.5 * amplitude(-30.0),
        1e-12,
        "a loud signal under a silent key",
    );
}

#[test]
fn the_ports_are_the_signal_the_key_the_control_inputs_then_the_output() {
    for (key, signals) in [(Key::Own, 1), (Key::SideChain, 2)] {
        let (mut node, _) = Gate::<f32>::new(ChannelMap::STEREO, key);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
        let mut want = vec![ChannelMap::MONO; signals + 5];
        want[..signals].fill(ChannelMap::STEREO);
        assert_eq!(maps, want);
        assert_eq!(declaration.audio_outputs().len(), 1);
        let (mut node, _) = Expander::<f32>::new(ChannelMap::STEREO, key);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        assert_eq!(declaration.audio_inputs().len(), signals + 6);
    }
}

#[test]
fn a_threshold_input_of_plus_forty_db_is_a_threshold_of_zero_db() {
    // The key of 0.1 is -20 dB: over the threshold of -40 dB, under 0 dB.
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_control(0, Source::Constant(40.0));
    let got = at_rest(gate::<f64>(Key::Own).0, OWN, step);
    assert_near(got, 0.1 * amplitude(-30.0), 1e-12, "the threshold at 0 dB");
}

#[test]
fn a_range_input_of_minus_ten_db_closes_the_gate_ten_db_deeper() {
    let step = InputBlock::new(480, Source::Constant(0.001), Source::Silence)
        .with_control(4, Source::Constant(-10.0));
    let got = at_rest(gate::<f64>(Key::Own).0, OWN, step);
    assert_near(got, 0.001 * amplitude(-40.0), 1e-12, "the range at -40 dB");
}

#[test]
fn a_range_past_zero_reads_as_zero() {
    let step = InputBlock::new(480, Source::Constant(0.001), Source::Silence)
        .with_control(4, Source::Constant(100.0));
    let got = at_rest(gate::<f64>(Key::Own).0, OWN, step);
    assert_near(got, 0.001, 1e-12, "the range at 0 dB");
}

#[test]
fn a_hold_input_of_plus_ten_ms_doubles_the_hold() {
    let open = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Constant(0.5))
        .with_control(3, Source::Constant(0.01));
    let closed = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Silence)
        .with_control(3, Source::Constant(0.01));
    let mut script = blocks(12, open);
    script.extend(blocks(3, closed));
    let out = played(gate::<f64>(Key::SideChain).0, SIDE_CHAIN, &script);
    let fall = 12 * 480;
    assert_near(
        out[fall + 959],
        1.0,
        1e-12,
        "the last frame of a hold of 20 ms",
    );
    assert!(out[fall + 960] < 1.0 - 1e-4, "{}", out[fall + 960]);
}

#[test]
fn a_ratio_input_moves_the_expander_ratio_in_octaves() {
    // An input of log2(1.5) octaves takes 2:1 to 3:1: 10 dB under the threshold is cut by 20 dB.
    let level = amplitude(-50.0);
    let step = InputBlock::new(480, Source::Constant(level), Source::Silence)
        .with_control(1, Source::Constant(1.5f64.log2()));
    let got = at_rest(expander::<f64>(Key::Own), EXPANDER, step);
    assert_near(got, level * amplitude(-20.0), 1e-12, "the ratio at 3");
}

#[test]
fn a_non_finite_control_input_moves_nothing() {
    let plain = InputBlock::new(480, Source::Constant(0.001), Source::Silence);
    let want = at_rest(gate::<f64>(Key::Own).0, OWN, plain);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let step = InputBlock::new(480, Source::Constant(0.001), Source::Constant(bad));
        let got = at_rest(gate::<f64>(Key::Own).0, OWN, step);
        assert_eq!(got.to_bits(), want.to_bits(), "{bad}");
    }
}

#[test]
fn a_ratio_input_is_read_at_the_frames_that_are_multiples_of_16() {
    // A ratio input that steps at 33, 40 or 47 is first read at frame 48; one that steps at 49 at 64.
    let play = |at: u64| {
        let step = InputBlock::new(128, Source::Noise(0.5), Source::Silence)
            .with_control(1, Source::Step(at));
        let (node, controls) = Expander::<f64>::new(ChannelMap::MONO, Key::Own);
        controls.threshold.store(Db::new(-3.0));
        bits(&played(node, EXPANDER, &[step]))
    };
    assert_eq!(play(33), play(40));
    assert_eq!(play(40), play(47));
    assert_ne!(play(47), play(49));
}

#[test]
fn a_threshold_input_is_read_at_every_frame() {
    // The key of 0.1 (-20 dB) is over the threshold of -20.5 dB. The input steps by +1 dB at frame
    // 1201, inside a block: the threshold is then over the key and the gate starts closing at that
    // frame, and not at the next multiple of 16.
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_control(0, Source::Step(1_201));
    let (node, controls) = gate::<f64>(Key::Own);
    controls.threshold.store(Db::new(-20.5));
    let out = played(node, OWN, &blocks(8, step));
    // The hold of 10 ms, 480 frames, keeps it open until frame 1201 + 480.
    assert_near(out[1_200 + 480], 0.1, 1e-9, "the last frame of the hold");
    assert!(out[1_201 + 480] < 0.1 - 1e-6, "{}", out[1_201 + 480]);
}

/// Sound, `silent` blocks of silence, sound.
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
fn the_gate_is_skipped_once_its_hold_and_release_have_run_out() {
    // The hold of 10 ms is 480 frames and the release of 5 ms a time constant of 240 frames, which
    // is within 120 dB after ceil(ln(1e-6) / ln(decay)) frames: the tail is 480 + 3317 frames, 60
    // blocks of 64. The 200 silent blocks are skipped after the 60th.
    let (node, _) = gate::<f64>(Key::Own);
    let (skipped, reported) = idle_of(node, OWN, &script(8, 200, Source::Silence, Source::Silence));
    assert_eq!(reported, 1, "one call reports");
    assert!(
        (139..=141).contains(&skipped),
        "{skipped} blocks skipped, want 140"
    );
}

#[test]
fn a_gate_with_a_longer_release_is_skipped_later() {
    let (node, controls) = gate::<f64>(Key::Own);
    controls.release.store(Seconds::new(10.0));
    let (skipped, reported) = idle_of(node, OWN, &script(8, 200, Source::Silence, Source::Silence));
    assert_eq!((skipped, reported), (0, 0));
}

#[test]
fn a_gate_never_reports_idle_while_an_input_has_sound() {
    let (node, _) = gate::<f64>(Key::SideChain);
    let key = script(1, 300, Source::Noise(0.1), Source::Silence);
    assert_eq!(idle_of(node, SIDE_CHAIN, &key), (0, 0));
    let (node, _) = gate::<f64>(Key::Own);
    let control = script(1, 300, Source::Silence, Source::Noise(0.1));
    assert_eq!(idle_of(node, OWN, &control), (0, 0));
    let (node, _) = gate::<f64>(Key::Own);
    let loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 300];
    assert_eq!(idle_of(node, OWN, &loud), (0, 0));
}

#[test]
fn a_gate_at_the_level_of_silence_is_skipped_once_it_is_open() {
    // A threshold at -144 dB opens the gate on silence: it rests open, which a clear (closed) would
    // not leave, so the node reports when the dsp gate says it is at rest, and keeps its state.
    let (node, controls) = gate::<f64>(Key::Own);
    controls.threshold.store(Db::FLOOR);
    let (skipped, reported) = idle_of(node, OWN, &script(8, 200, Source::Silence, Source::Silence));
    assert_eq!(reported, 1, "one call reports");
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn an_expander_that_rests_part_open_is_skipped_once_it_is_at_rest() {
    // A ratio of 1.01 under a threshold 104 dB over the level of silence rests a dB under open.
    let (node, controls) = Expander::<f64>::new(ChannelMap::MONO, Key::Own);
    controls.threshold.store(Db::new(-40.0));
    controls.ratio.store(CompressionRatio::new(1.01).unwrap());
    controls.attack.store(Seconds::new(0.001));
    controls.release.store(Seconds::new(0.005));
    controls.hold.store(Seconds::new(0.01));
    let (skipped, reported) = idle_of(
        node,
        EXPANDER,
        &script(8, 400, Source::Silence, Source::Silence),
    );
    assert_eq!(reported, 1, "one call reports");
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn a_gate_that_rests_open_gives_the_bits_of_one_that_runs_the_silence() {
    let make = || {
        let (node, controls) = Gate::<f32>::new(ChannelMap::STEREO, Key::Own);
        controls.threshold.store(Db::FLOOR);
        controls.attack.store(Seconds::new(0.001));
        Instance::new(node)
    };
    let script = sound_between_silences(BLOCK, 1, 3, 100, 0.5);
    assert!(honest_idle_skips(make, OWN, &script) > 100);
    let skipped = skipping_equals_running(make, OWN, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn an_expander_that_rests_part_open_gives_the_bits_of_one_that_runs_the_silence() {
    let make = || {
        let (node, controls) = Expander::<f32>::new(ChannelMap::STEREO, Key::Own);
        controls.threshold.store(Db::new(-40.0));
        controls.ratio.store(CompressionRatio::new(1.01).unwrap());
        controls.attack.store(Seconds::new(0.001));
        controls.release.store(Seconds::new(0.005));
        controls.hold.store(Seconds::new(0.01));
        Instance::new(node)
    };
    let script = sound_between_silences(BLOCK, 1, 3, 400, 0.5);
    assert!(honest_idle_skips(make, EXPANDER, &script) > 100);
    let skipped = skipping_equals_running(make, EXPANDER, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || {
            let (node, controls) = Gate::<f32>::new(ChannelMap::STEREO, Key::Own);
            controls.release.store(Seconds::new(0.005));
            controls.hold.store(Seconds::new(0.01));
            // The range is written while the gate is skipped, and ramps over 5 ms in a gate that
            // is called through the silence.
            Instance::new(node).with_tweak(move |block| {
                if block == 90 {
                    controls.range.store(Db::new(-30.0));
                }
            })
        },
        OWN,
        &idle_script(1, 100, 0.5),
    );
    assert!(skipped > 100, "{skipped} blocks skipped");
}

fn own_keyed_gate<F: Float>() -> Instance<F> {
    Instance::new(gate::<F>(Key::Own).0)
}

fn side_chain_gate<F: Float>() -> Instance<F> {
    Instance::new(gate::<F>(Key::SideChain).0)
}

/// A constant 0.001 on the signal with a key of `first` for `frames` frames, then of `second`
/// for `more`.
fn keyed_script(first: f64, frames: usize, second: f64, more: usize) -> Vec<InputBlock> {
    let step = |frames, key| {
        InputBlock::new(frames, Source::Constant(0.001), Source::Silence)
            .with_signal(1, Source::Constant(key))
    };
    vec![step(frames, first), step(more, second)]
}

#[test]
fn a_gate_control_input_is_added_to_its_cell_once() {
    let moved = |set: &dyn Fn(&GateControls)| {
        let (node, controls) = gate::<f64>(Key::SideChain);
        set(&controls);
        Instance::new(node)
    };
    let closed = keyed_script(0.0, 9_600, 0.0, 0);
    let opening = keyed_script(0.1, 48, 0.0, 0);
    // The hold of 10 ms is over 480 frames after the key falls, and the release under way.
    let closing = keyed_script(0.1, 9_600, 0.0, 600);
    let cases = [
        (
            moved(&|c| c.threshold.store(Db::new(-19.0))),
            &opening[..1],
            (0, 21.0),
        ),
        (
            moved(&|c| c.attack.store(Seconds::new(0.002))),
            &opening[..1],
            (1, 1.0),
        ),
        (
            moved(&|c| c.release.store(Seconds::new(0.01))),
            &closing[..],
            (2, 1.0),
        ),
        (
            moved(&|c| c.hold.store(Seconds::new(0.012))),
            &closing[..],
            (3, 0.002),
        ),
        (
            moved(&|c| c.range.store(Db::new(-24.0))),
            &closed[..1],
            (4, 6.0),
        ),
    ];
    for (moved, script, input) in cases {
        input_is_the_moved_cell(side_chain_gate, moved, SIDE_CHAIN, script, input);
    }
}

#[test]
fn a_gate_control_input_acts_at_the_frame_it_moves() {
    // The gate opens from frame 0 for 9600 frames, holds for 480 and closes. Each input steps by 1
    // at a frame inside a stretch of the grid while what it moves is under way; the threshold's
    // step is timed by `a_threshold_input_is_read_at_every_frame`.
    let script = keyed_script(0.1, 9_600, 0.0, 960);
    for (control, at) in [(1, 21), (2, 10_101), (4, 10_101)] {
        assert_eq!(
            first_frame_acted_on(
                side_chain_gate::<f64>,
                SIDE_CHAIN,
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
fn a_hold_input_is_the_hold_of_the_last_open_frame() {
    // The key falls at frame 960 and the cell holds for 480 frames. An input of 1 s more from the
    // last open frame, 959, keeps the gate open past them; the same from frame 960 on holds nothing
    // longer.
    let script = keyed_script(0.1, 960, 0.0, 960);
    assert_eq!(
        first_frame_acted_on(
            side_chain_gate::<f64>,
            SIDE_CHAIN,
            &script,
            3,
            Source::Step(959)
        ),
        Some(960 + 480),
    );
    assert_eq!(
        first_frame_acted_on(
            side_chain_gate::<f64>,
            SIDE_CHAIN,
            &script,
            3,
            Source::Step(960)
        ),
        None,
    );
}

#[test]
fn an_expander_threshold_input_acts_at_the_frame_it_moves() {
    let script = blocks(
        8,
        InputBlock::new(480, Source::Constant(0.001), Source::Silence),
    );
    let make = || Instance::new(expander::<f64>(Key::Own));
    assert_eq!(
        first_frame_acted_on(make, EXPANDER, &script, 0, Source::Step(2_001)),
        Some(2_001),
    );
}

#[test]
fn zero_and_non_finite_gate_inputs_move_nothing() {
    zero_and_nan_inputs_move_nothing(own_keyed_gate::<f32>, OWN, Source::Noise(0.02));
    zero_and_nan_inputs_move_nothing(
        || Instance::new(expander::<f64>(Key::Own)),
        EXPANDER,
        Source::Noise(0.02),
    );
}

#[test]
fn a_driven_gate_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    driven_is_the_same_at_every_cut(own_keyed_gate::<f64>, OWN);
    driven_is_the_same_at_every_cut(
        || Instance::new(expander::<f32>(Key::SideChain)),
        EXPANDER_SIDE_CHAIN,
    );
}

#[test]
fn a_driven_gate_is_skipped_and_gives_the_bits_of_one_that_runs_the_silence() {
    let script = driven_between_silences(OWN, 400);
    assert!(skipping_equals_running(own_keyed_gate::<f64>, OWN, &script) > 0);
    let script = driven_between_silences(EXPANDER, 400);
    let make = || Instance::new(expander::<f64>(Key::Own));
    assert!(skipping_equals_running(make, EXPANDER, &script) > 0);
}

#[test]
fn a_range_written_as_the_tail_runs_out_is_ramped_before_the_gate_is_skipped() {
    a_write_as_the_tail_runs_out_is_ramped(
        || {
            let (node, controls) = gate::<f64>(Key::Own);
            (Instance::new(node), move || {
                controls.range.store(Db::new(-6.0));
            })
        },
        OWN,
    );
}

/// The first block of a gate that silence opens, first called at frame `at`, after silence from
/// frame `first`.
fn block_of_a_gate_that_silence_opens(first: u64, at: u64) -> Vec<f32> {
    let (mut node, controls) = gate::<f32>(Key::Own);
    controls.threshold.store(Db::FLOOR);
    block_after_silence::<6>(&mut node, first, at, &[0.001; BLOCK])
}

#[test]
fn a_gate_there_from_frame_0_starts_closed() {
    let block = block_of_a_gate_that_silence_opens(0, 0);
    assert!(block[0] < 0.0001, "open from the first frame: {}", block[0]);
}

#[test]
fn a_gate_that_silence_opens_added_late_is_open() {
    let added = block_of_a_gate_that_silence_opens(48_000, 48_000);
    let silent = block_of_a_gate_that_silence_opens(0, 48_000);
    assert_alike(&silent, &[0.001; BLOCK]);
    assert_alike(&added, &silent);
}

/// The first block of a 2:1 expander that silence leaves part open, first called at frame `at`,
/// after silence from frame `first`. Its threshold of -130 dB is 14 dB over silence.
fn block_of_an_expander_resting_part_open(first: u64, at: u64) -> Vec<f32> {
    let (mut node, controls) = Expander::<f32>::new(ChannelMap::MONO, Key::Own);
    controls.threshold.store(Db::new(-130.0));
    controls.range.store(Db::new(-30.0));
    block_after_silence::<7>(&mut node, first, at, &[0.001; BLOCK])
}

#[test]
fn an_expander_that_rests_part_open_added_late_is_part_open() {
    let added = block_of_an_expander_resting_part_open(48_000, 48_000);
    let silent = block_of_an_expander_resting_part_open(0, 48_000);
    // Between closed, 30 dB down, and open: about 14 dB down.
    assert!(
        silent[0] > 0.000_1 && silent[0] < 0.000_4,
        "not part open: {}",
        silent[0]
    );
    assert_alike(&added, &silent);
}
