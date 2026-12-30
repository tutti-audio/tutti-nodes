//! The transient shaper: the gain of the onset and of the decay at a stated frame, the control
//! inputs and idle.

use crate::support::{
    BLOCK, a_write_as_the_tail_runs_out_is_ramped, amplitude, assert_near, assert_widths_agree,
    blocks, driven_between_silences, driven_is_the_same_at_every_cut, every_check,
    first_frame_acted_on, honest_idle_skips, idle_of, idle_script, input_is_the_moved_cell, played,
    to_decibels, with_input, zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_dynamics::{TransientControls, TransientShaper, TransientTime, TransientTimes};
use tutti_units::{Db, Seconds};

const SHAPE: Shape = Shape::new(1, 2);

/// The envelopes of 1 ms (48 frames) and 30 ms (1440 frames).
fn times() -> TransientTimes {
    TransientTimes::default()
}

fn shaper<F: Float>(attack: f64, sustain: f64) -> (TransientShaper<F>, TransientControls) {
    let (node, controls) = TransientShaper::new(ChannelMap::MONO, times());
    controls.attack.store(Db::new(attack));
    controls.sustain.store(Db::new(sustain));
    (node, controls)
}

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = TransientShaper::<F>::new(map, times());
    Instance::new(node).with_tweak(move |block| {
        controls
            .attack
            .store(Db::new(6.0 * (block % 5) as f64 - 12.0));
        controls
            .sustain
            .store(Db::new(6.0 * (block % 4) as f64 - 9.0));
    })
}

#[test]
fn the_transient_shaper_passes_the_checks() {
    every_check::<f32>(|| moving(ChannelMap::MONO), SHAPE);
    every_check::<f64>(|| moving(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        1e-4,
    );
}

/// The fast and the slow envelope of a constant 1 after `n` frames of it, from rest.
fn envelopes_after(n: usize) -> (f64, f64) {
    (
        1.0 - (-(n as f64) / 48.0).exp(),
        1.0 - (-(n as f64) / 1440.0).exp(),
    )
}

#[test]
fn the_onset_of_a_constant_is_lifted_by_the_attack_times_one_less_the_ratio_of_the_envelopes() {
    // A constant 1 from frame 0, an attack of 12 dB and a sustain of 6 dB that does not act while the
    // fast envelope is over the slow one. After 48 frames (the fast time) the fast envelope is
    // 1 - 1/e and the slow one 1 - e^(-1/30): the gain is 12 (1 - s / f) dB.
    let script = blocks(
        1,
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
    );
    let out = played(shaper::<f64>(12.0, 6.0).0, SHAPE, &script);
    for n in [1, 10, 48, 200] {
        let (fast, slow) = envelopes_after(n);
        let want = amplitude(12.0 * (1.0 - slow / fast));
        assert_near(
            out[n - 1],
            want,
            1e-9,
            &format!("the gain at frame {}", n - 1),
        );
    }
}

#[test]
fn a_negative_attack_cuts_the_onset() {
    let script = blocks(
        1,
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
    );
    let out = played(shaper::<f64>(-12.0, 0.0).0, SHAPE, &script);
    let (fast, slow) = envelopes_after(48);
    assert_near(
        out[47],
        amplitude(-12.0 * (1.0 - slow / fast)),
        1e-9,
        "a cut onset",
    );
}

#[test]
fn a_steady_level_is_not_changed() {
    let script = blocks(
        80,
        InputBlock::new(480, Source::Constant(0.5), Source::Silence),
    );
    let out = played(shaper::<f64>(12.0, -12.0).0, SHAPE, &script);
    assert_near(*out.last().unwrap(), 0.5, 1e-4, "a steady level");
}

#[test]
fn the_decay_of_a_fall_is_moved_by_the_sustain_times_one_less_the_ratio_of_the_envelopes() {
    // A constant 1 for 80 blocks, then a constant 0.1: the fast envelope falls to 0.1 faster than the
    // slow one, which is over it, and the gain is sustain * (1 - f / s) dB.
    let loud = InputBlock::new(480, Source::Constant(1.0), Source::Silence);
    let quiet = InputBlock::new(480, Source::Constant(0.1), Source::Silence);
    let mut script = blocks(80, loud);
    script.extend(blocks(1, quiet));
    let out = played(shaper::<f64>(6.0, -12.0).0, SHAPE, &script);
    let from = 80 * 480;
    for n in [1, 10, 48, 200] {
        // The levels at rest are 1 for the gap, so the two envelopes fall to 0.1 from near 1.
        let fall = |tau: f64| 0.1 + 0.9 * (-(n as f64) / tau).exp();
        let (fast, slow) = (fall(48.0), fall(1440.0));
        let want = 0.1 * amplitude(-12.0 * (1.0 - fast / slow));
        assert_near(
            out[from + n - 1],
            want,
            2e-4,
            &format!("the gain {n} frames into the fall"),
        );
    }
}

#[test]
fn the_amount_is_the_most_the_gain_adds() {
    // The gain at any frame of a rising constant is under the attack: the output is under 1 plus it.
    let script = blocks(
        1,
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
    );
    let out = played(shaper::<f64>(12.0, 0.0).0, SHAPE, &script);
    assert!(out.iter().all(|&x| to_decibels(x) <= 12.0 + 1e-9));
}

#[test]
fn an_attack_past_the_largest_amount_reads_as_the_largest() {
    let script = blocks(
        1,
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
    );
    let past = played(shaper::<f64>(100.0, 0.0).0, SHAPE, &script);
    let largest = played(shaper::<f64>(24.0, 0.0).0, SHAPE, &script);
    assert_eq!(past, largest);
}

#[test]
fn an_attack_input_of_plus_six_db_adds_six_db_to_the_amount() {
    // The onset is at frame 480, after the amount's ramp of 5 ms (240 frames) to the input's 6 dB.
    let step = InputBlock::new(480, Source::Step(480), Source::Silence)
        .with_control(0, Source::Constant(6.0));
    let out = played(shaper::<f64>(6.0, 0.0).0, SHAPE, &[step; 2]);
    let (fast, slow) = envelopes_after(48);
    assert_near(
        out[480 + 47],
        amplitude(12.0 * (1.0 - slow / fast)),
        1e-9,
        "an attack of 12 dB",
    );
}

#[test]
fn a_sustain_input_of_minus_six_db_adds_minus_six_db_to_the_amount() {
    let loud = InputBlock::new(480, Source::Constant(1.0), Source::Silence);
    let quiet = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_control(1, Source::Constant(-6.0));
    let mut script = blocks(80, loud);
    script.extend(blocks(1, quiet));
    // The control input of the loud blocks is silent, so the sustain is -6 dB there and -12 dB in the
    // fall, which the ramp of 5 ms (240 frames) takes: read the fall after the ramp.
    let out = played(shaper::<f64>(0.0, -6.0).0, SHAPE, &script);
    let n = 400;
    let fall = |tau: f64| 0.1 + 0.9 * (-(n as f64) / tau).exp();
    let want = 0.1 * amplitude(-12.0 * (1.0 - fall(48.0) / fall(1440.0)));
    assert_near(out[80 * 480 + n - 1], want, 2e-4, "a sustain of -12 dB");
}

#[test]
fn the_envelope_times_set_how_fast_the_onset_is_read() {
    // With a fast time of 2 ms (96 frames) the onset at frame 96 reads as 1 - 1/e.
    let fast = TransientTime::new(Seconds::new(0.002)).unwrap();
    let slow = TransientTime::new(Seconds::new(0.03)).unwrap();
    let times = TransientTimes::new(fast, slow).unwrap();
    let (node, controls) = TransientShaper::<f64>::new(ChannelMap::MONO, times);
    controls.attack.store(Db::new(12.0));
    let out = played(
        node,
        SHAPE,
        &[InputBlock::new(480, Source::Constant(1.0), Source::Silence)],
    );
    let f = 1.0 - (-1.0f64).exp();
    let s = 1.0 - (-96.0f64 / 1440.0).exp();
    assert_near(
        out[95],
        amplitude(12.0 * (1.0 - s / f)),
        1e-9,
        "a fast time of 2 ms",
    );
}

#[test]
fn the_ports_are_the_signal_the_two_control_inputs_then_the_output() {
    let (mut node, _) = TransientShaper::<f32>::new(ChannelMap::STEREO, times());
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(
        maps,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
    assert_eq!(declaration.audio_outputs().len(), 1);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

fn script(loud: usize, silent: usize, control: Source) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Constant(0.5), Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control);
        silent
    ]);
    script
}

#[test]
fn the_shaper_is_skipped_once_its_slow_envelope_has_run_out() {
    // The envelopes are counted to the floor times the fast pole's first step, 1 - e^(-1/48),
    // over the gain's slope and lift with amounts of 6 dB, 6 ln 10 / 20 and 6 dB: 156.5 dB down,
    // which the slow envelope of 1440 frames takes 25 947 frames to fall: 406 blocks of 64. The
    // 500 silent blocks after the 406th are skipped.
    let (skipped, reported) = idle_of(
        shaper::<f64>(6.0, 6.0).0,
        SHAPE,
        &script(8, 500, Source::Silence),
    );
    assert_eq!(reported, 1, "one call reports");
    assert!(
        (93..=95).contains(&skipped),
        "{skipped} blocks skipped, want 94"
    );
}

#[test]
fn the_shaper_never_reports_idle_while_an_input_has_sound() {
    assert_eq!(
        idle_of(
            shaper::<f64>(6.0, 6.0).0,
            SHAPE,
            &script(1, 500, Source::Noise(0.1))
        ),
        (0, 0)
    );
    let loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 500];
    assert_eq!(idle_of(shaper::<f64>(6.0, 6.0).0, SHAPE, &loud), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || {
            let (node, controls) = TransientShaper::<f32>::new(
                ChannelMap::STEREO,
                TransientTimes::new(
                    TransientTime::new(Seconds::new(0.0005)).unwrap(),
                    TransientTime::new(Seconds::new(0.002)).unwrap(),
                )
                .unwrap(),
            );
            controls.attack.store(Db::new(6.0));
            controls.sustain.store(Db::new(-6.0));
            // The attack is written while the shaper is skipped, and ramps over 5 ms in one that is
            // called through the silence.
            Instance::new(node).with_tweak(move |block| {
                if block == 60 {
                    controls.attack.store(Db::new(12.0));
                }
            })
        },
        SHAPE,
        &idle_script(1, 100, 0.5),
    );
    assert!(skipped > 80, "{skipped} blocks skipped");
}

fn lifting<F: Float>() -> Instance<F> {
    Instance::new(shaper::<F>(6.0, 6.0).0)
}

/// A constant 1 for 480 frames, then 0.1: an onset, then a decay.
fn onset_then_decay() -> Vec<InputBlock> {
    vec![
        InputBlock::new(480, Source::Constant(1.0), Source::Silence),
        InputBlock::new(480, Source::Constant(0.1), Source::Silence),
    ]
}

#[test]
fn an_amount_input_scales_the_gain_from_the_frame_it_moves() {
    // The gain in dB is the amount times a figure of the envelopes alone, so an input of 1 dB on an
    // amount of 6 dB takes the gain to 7/6 of itself in dB, from the frame it steps at: the attack
    // on the onset and the sustain on the decay.
    let script = onset_then_decay();
    let plain = tutti_nodes_contract::played(lifting::<f64>(), SHAPE, &script);
    for (control, at, level) in [(0, 101, 1.0), (1, 701, 0.1)] {
        let driven = with_input(&script, control, Source::Step(at as u64));
        let driven = tutti_nodes_contract::played(lifting::<f64>(), SHAPE, &driven);
        assert_near(driven[at - 1], plain[at - 1], 0.0, "the frame before");
        for n in [at, at + 100] {
            let want = to_decibels(plain[n] / level) * 7.0 / 6.0;
            assert_near(
                to_decibels(driven[n] / level),
                want,
                1e-9,
                &format!("frame {n}"),
            );
        }
    }
}

#[test]
fn an_amount_input_is_added_to_its_cell_once() {
    let script = onset_then_decay();
    input_is_the_moved_cell(
        lifting,
        Instance::new(shaper::<f64>(8.0, 6.0).0),
        SHAPE,
        &script[..1],
        (0, 2.0),
    );
    input_is_the_moved_cell(
        lifting,
        Instance::new(shaper::<f64>(6.0, 3.0).0),
        SHAPE,
        &script,
        (1, -3.0),
    );
    assert_eq!(
        first_frame_acted_on(lifting::<f64>, SHAPE, &script, 0, Source::Step(101)),
        Some(101),
    );
}

#[test]
fn zero_and_non_finite_amount_inputs_move_nothing() {
    zero_and_nan_inputs_move_nothing(lifting::<f32>, SHAPE, Source::Noise(0.5));
}

#[test]
fn a_driven_shaper_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    driven_is_the_same_at_every_cut(lifting::<f64>, SHAPE);
}

#[test]
fn a_driven_shaper_is_skipped_once_its_envelopes_have_fallen_and_its_reports_are_honest() {
    let script = driven_between_silences(SHAPE, 500);
    assert!(honest_idle_skips(lifting::<f64>, SHAPE, &script) > 0);
}

#[test]
fn an_attack_written_as_the_tail_runs_out_is_ramped_before_the_shaper_is_skipped() {
    a_write_as_the_tail_runs_out_is_ramped(
        || {
            let (node, controls) = shaper::<f64>(0.0, 0.0);
            (Instance::new(node), move || {
                controls.attack.store(Db::new(12.0));
            })
        },
        SHAPE,
    );
}
