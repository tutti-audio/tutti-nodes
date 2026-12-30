//! Freeverb: where the response starts, how long it rings, the width and the level, the controls
//! and their ranges, the checks every node passes and idle.

use crate::support::{
    BLOCK, FAR, RATE, assert_near, assert_reports_at_the_tail, call, channel, config_at,
    correlation, first_nonzero, freeze, impulse_response, played, schroeder_t60,
};
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_reverb::{Freeverb as DspFreeverb, FreeverbControls as DspControls};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_reverb::{Freeverb, FreeverbControls};
use tutti_units::{Db, Mix, SampleRate, Samples, Seconds, StereoWidth};

/// One signal input and the room, damping, pre-delay, width and wet control inputs.
const SHAPE: Shape = Shape::new(1, 5);

/// A mono Freeverb at a room and a damping, and its cells.
fn reverb<F: Float>(room: f64, damp: f64) -> (Freeverb<F>, FreeverbControls) {
    let (node, controls) = Freeverb::new(ChannelMap::MONO);
    controls.room.store(Mix::new(room).unwrap());
    controls.damp.store(Mix::new(damp).unwrap());
    (node, controls)
}

/// The two output channels of `frames` frames of the response of a mono Freeverb.
fn response(node: Freeverb<f64>, frames: usize) -> Vec<Vec<f64>> {
    impulse_response(node, SHAPE, 2, frames)
}

#[test]
fn the_ports_are_the_signal_then_the_five_control_inputs_then_the_output() {
    let (mut node, _) = Freeverb::<f32>::new(ChannelMap::STEREO);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    let mut want = vec![ChannelMap::STEREO];
    want.extend([ChannelMap::MONO; 5]);
    assert_eq!(maps, want);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert!(declaration.audio_in_places().is_empty());
}

#[test]
fn the_reverb_is_not_latency() {
    let (mut node, _) = reverb::<f32>(0.5, 0.5);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn the_first_sound_is_the_shortest_comb_of_each_channel_at_the_rate() {
    // The combs are 1116 frames (left) and 1139 (right) at 44.1 kHz, scaled to 48 kHz and rounded:
    // 1215 and 1240. The impulse, through the four all-passes of the original, comes out at
    // Freeverb's input gain 0.015.
    let (node, _) = reverb::<f64>(0.5, 0.5);
    let out = response(node, 2_000);
    assert_eq!(first_nonzero(&out[0]), Some(1_215));
    assert_eq!(first_nonzero(&out[1]), Some(1_240));
    assert_near(out[0][1_215], 0.015, 1e-12, "the left impulse");
}

#[test]
fn the_pre_delay_moves_the_first_sound_by_exactly_its_frames() {
    for frames in [1.0, 100.0, 480.0, 2_400.0] {
        let (node, controls) = reverb::<f64>(0.5, 0.5);
        controls.pre_delay.store(Seconds::new(frames / RATE));
        let out = response(node, 4_000);
        assert_eq!(
            first_nonzero(&out[0]),
            Some(1_215 + frames as usize),
            "{frames} frames of pre-delay"
        );
    }
}

#[test]
fn the_wet_level_scales_the_impulse_by_its_decibels() {
    for db in [-20.0, -6.0, 6.0, 12.0] {
        let (node, controls) = reverb::<f64>(0.5, 0.5);
        controls.wet.store(Db::new(db));
        let out = response(node, 1_300);
        assert_near(
            out[0][1_215],
            0.015 * 10f64.powf(db / 20.0),
            1e-12,
            &format!("{db} dB"),
        );
    }
}

#[test]
fn a_pre_delay_above_the_longest_reads_as_the_longest() {
    // The longest pre-delay is 0.5 s, 24000 frames, and the cell asks for 5 s.
    let (node, controls) = reverb::<f64>(0.5, 0.5);
    controls.pre_delay.store(Seconds::new(5.0));
    let out = response(node, 26_000);
    assert_eq!(first_nonzero(&out[0]), Some(1_215 + 24_000));
}

/// The left channel of a mono Freeverb over 200 blocks of silence and then an impulse at the first
/// frame of the 201st, with control input `input` reading `value` throughout.
fn response_with_input(node: Freeverb<f64>, input: usize, value: f64) -> Vec<f64> {
    let steps = |signal| {
        InputBlock::new(BLOCK, signal, Source::Silence).with_control(input, Source::Constant(value))
    };
    let mut script = vec![steps(Source::Silence); 200];
    script.push(steps(Source::Impulse(64 * 200)));
    script.extend(vec![steps(Source::Silence); 800]);
    let out = played(Instance::new(node), SHAPE, &script);
    channel(&out, BLOCK, 2, 0)[64 * 200..].to_vec()
}

#[test]
fn a_pre_delay_input_adds_seconds_to_the_cell() {
    // 480 frames of input on a cell of 0: the delay glides there in 3840 frames, before the impulse.
    let (node, _) = reverb::<f64>(0.5, 0.5);
    let out = response_with_input(node, 2, 480.0 / RATE);
    assert_eq!(first_nonzero(&out), Some(1_215 + 480));
}

#[test]
fn a_wet_input_adds_decibels_to_the_cell() {
    let (node, _) = reverb::<f64>(0.5, 0.5);
    let out = response_with_input(node, 4, 20.0);
    assert_near(out[1_215], 0.15, 1e-12, "the first sound at +20 dB");
}

#[test]
fn a_width_input_adds_to_the_cell() {
    // A width of 1 and an input of -1 is a width of 0: the two channels are one signal.
    let (node, _) = reverb::<f64>(0.5, 0.5);
    let steps = |signal| {
        InputBlock::new(BLOCK, signal, Source::Silence).with_control(3, Source::Constant(-1.0))
    };
    let mut script = vec![steps(Source::Silence); 10];
    script.push(steps(Source::Impulse(640)));
    script.extend(vec![steps(Source::Silence); 300]);
    let out = played(Instance::new(node), SHAPE, &script);
    let (left, right) = (channel(&out, BLOCK, 2, 0), channel(&out, BLOCK, 2, 1));
    assert!(left.iter().any(|&y| y != 0.0));
    assert_eq!(left, right);
}

#[test]
fn a_room_input_adds_to_the_cell_and_stops_at_the_largest() {
    // A room of 0 and an input of 5 is a room of 1: the energy of the response falls tens of decibels,
    // not 120, in 3 s.
    let (node, _) = reverb::<f64>(0.0, 0.0);
    let steps = |signal| {
        InputBlock::new(BLOCK, signal, Source::Silence).with_control(0, Source::Constant(5.0))
    };
    let mut script = vec![steps(Source::Impulse(0))];
    script.extend(vec![steps(Source::Silence); 3 * 48_000 / BLOCK]);
    let out = played(Instance::new(node), SHAPE, &script);
    let left = channel(&out, BLOCK, 2, 0);
    let energy = |from: usize, to: usize| left[from..to].iter().map(|y| y * y).sum::<f64>();
    assert!(energy(2 * 48_000, 3 * 48_000) > energy(0, 48_000) * 1e-3);
}

#[test]
fn a_nan_in_the_signal_is_cleared_from_the_pre_delay_and_never_comes_out() {
    // A pre-delay of 0.1 s keeps its input for 4800 frames: the block with a NaN is passed on, and the
    // line is cleared after it, so that the NaN never leaves it.
    let (node, controls) = reverb::<f64>(0.5, 0.5);
    controls.pre_delay.store(Seconds::new(0.1));
    let mut steps = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence)];
    steps.push(InputBlock::new(
        BLOCK,
        Source::Constant(f64::NAN),
        Source::Silence,
    ));
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        400
    ]);
    let out = played(Instance::new(node), SHAPE, &steps);
    assert!(out.iter().all(|y| y.is_finite()));
}

#[test]
fn a_wet_level_above_the_greatest_reads_as_the_greatest() {
    // The greatest level is 24 dB.
    let (node, controls) = reverb::<f64>(0.5, 0.5);
    controls.wet.store(Db::new(40.0));
    let out = response(node, 1_300);
    assert_near(
        out[0][1_215],
        0.015 * 10f64.powf(24.0 / 20.0),
        1e-12,
        "the level at the greatest",
    );
}

#[test]
fn the_wet_level_at_the_floor_is_silence() {
    let (node, controls) = reverb::<f64>(0.5, 0.5);
    controls.wet.store(Db::FLOOR);
    let out = response(node, 4_000);
    assert!(out.iter().flatten().all(|&y| y == 0.0));
}

/// The decay times of the combs at the room 0 and no damping, in seconds: each comb loses 20
/// `log10(0.7)` dB a trip of its length, which is 60 dB in `60 / (-20 log10 0.7)` trips.
fn comb_t60s() -> (f64, f64) {
    let trips = 60.0 / (-20.0 * 0.7f64.log10());
    let length = |tuning: f64| (tuning * 48_000.0 / 44_100.0).round() / RATE;
    // The shortest comb of the left channel and the longest of the right.
    (length(1_116.0) * trips, length(1_617.0 + 23.0) * trips)
}

#[test]
fn the_energy_falls_60_db_between_the_decay_times_of_the_shortest_and_the_longest_comb() {
    // The energy of the response is the sum of the energies of eight combs, each falling at its own
    // rate, so the curve falls 60 dB after the fastest comb's time and no later than the slowest's.
    let (node, _) = reverb::<f64>(0.0, 0.0);
    let out = response(node, 4 * 48_000);
    let (fastest, slowest) = comb_t60s();
    let t60 = schroeder_t60(&out[0]);
    assert!(
        (fastest * 0.95..=slowest * 1.1).contains(&t60),
        "{t60} s is not in {fastest} s to {slowest} s"
    );
}

#[test]
fn a_larger_room_rings_longer() {
    let t60 = |room| {
        let (node, _) = reverb::<f64>(room, 0.0);
        schroeder_t60(&response(node, 12 * 48_000)[0])
    };
    assert!(t60(0.0) < t60(0.5) && t60(0.5) < t60(1.0));
}

#[test]
fn a_width_of_zero_makes_the_two_channels_the_same_signal() {
    let (node, controls) = reverb::<f64>(0.5, 0.5);
    controls.width.store(StereoWidth::MONO);
    let out = response(node, 20_000);
    assert!(out[0].iter().any(|&y| y != 0.0));
    assert_eq!(out[0], out[1], "the channels are one signal");
    assert_near(correlation(&out[0], &out[1]), 1.0, 1e-12, "correlation");
}

#[test]
fn a_width_of_one_leaves_the_channels_nearly_uncorrelated() {
    // The right channel's lines are 23 frames (at 44.1 kHz) longer than the left's, so the two
    // channels are the response of different combs: their correlation at lag 0 is under 0.2.
    let (node, _) = reverb::<f64>(0.5, 0.5);
    let out = response(node, 2 * 48_000);
    let rho = correlation(&out[0], &out[1]);
    assert!(rho.abs() < 0.2, "correlation {rho}");
}

#[test]
fn a_room_written_after_prepare_is_heard_from_the_next_block() {
    // A room of 1 loses 0.175 dB a trip of at most 37 ms, so after 3 s the energy has fallen by tens
    // of decibels and not by the 120 a room of 0 reaches.
    let (node, controls) = reverb::<f64>(0.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 0 {
            controls.room.store(Mix::WET);
        }
    });
    let steps =
        vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence); 3 * 48_000 / BLOCK];
    let out = played(instance, SHAPE, &steps);
    let left = channel(&out, BLOCK, 2, 0);
    let energy = |from: usize, to: usize| left[from..to].iter().map(|y| y * y).sum::<f64>();
    let (head, tail) = (energy(0, 48_000), energy(2 * 48_000, 3 * 48_000));
    assert!(tail > head * 1e-3, "tail {tail:e} against head {head:e}");
}

/// A Freeverb whose cells move before every block, so a check also covers cells that change, in
/// blocks where the control inputs are silent and where they are not.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Freeverb::<F>::new(map);
    Instance::new(node).with_tweak(move |block| {
        controls
            .room
            .store(Mix::new(0.1 * (1 + block % 9) as f64).unwrap());
        controls
            .damp
            .store(Mix::new(0.2 * (block % 5) as f64).unwrap());
        controls
            .pre_delay
            .store(Seconds::new(0.0005 * (block % 7) as f64));
        controls
            .width
            .store(StereoWidth::new(0.5 * (block % 4) as f64).unwrap());
        controls.wet.store(Db::new(-3.0 * (block % 3) as f64));
    })
}

fn every_check<F: Float>(map: ChannelMap) {
    // The first response of a reverb is a comb's trip after the impulse, so the latency check is
    // not one of them.
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn freeverb_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn freeverb_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn freeverb_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn freeverb_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn freeverb_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        let config = RenderConfig::new(
            SampleRate::HZ_44100,
            MaxBlock::new(Samples::new(max)).unwrap(),
            RenderMode::Realtime,
        );
        let make = || moving::<f32>(ChannelMap::MONO);
        writes_every_output_sample(make, SHAPE, config).unwrap();
        non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
        silent_control_equals_knob(make, SHAPE, config).unwrap();
        output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    }
}

/// The bound on the difference of the f32 and f64 output over noise of amplitude 0.5 while the cells
/// move: a few units in the last place of an `f32` at an output of about 1.
const WIDTH_BOUND: f64 = 1e-4;

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        WIDTH_BOUND,
    )
    .unwrap();
}

/// `loud` blocks of an impulse at the first frame, then `silent` blocks of silence.
fn ring_script(loud: usize, silent: usize) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    script
}

#[test]
fn the_output_is_the_reverbs_until_the_ring_out_is_over_and_exact_zero_after_it() {
    // Room 0 and damping 0 ring for under a second; the node is skipped some time after that and
    // what it did not render is 120 dB under the impulse.
    let (node, _) = reverb::<f64>(0.0, 0.0);
    let silent = 3_000;
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, silent),
    );
    assert!(
        rendered.skipped > 0 && rendered.skipped < silent,
        "{} blocks skipped",
        rendered.skipped
    );
    let heard: Vec<f64> = rendered.blocks.iter().flatten().copied().collect();
    let first_skipped = heard.len() - rendered.skipped * BLOCK * 2;
    assert!(heard[first_skipped..].iter().all(|y| y.to_bits() == 0));
    let before = &heard[..first_skipped];
    assert!(before.iter().any(|&y| y != 0.0));
}

#[test]
fn a_freeverb_reports_idle_when_the_dsps_tail_to_the_floor_has_run() {
    let mut dsp = DspFreeverb::<f64>::new(SampleRate::HZ_8000);
    let aim = DspControls {
        room: Mix::new(0.2).unwrap(),
        damp: Mix::new(0.5).unwrap(),
    };
    dsp.retarget(&aim);
    dsp.jump_to_target();
    let (node, _) = reverb::<f64>(0.2, 0.5);
    assert_reports_at_the_tail(
        Instance::new(node),
        SHAPE,
        SampleRate::HZ_8000,
        dsp.tail(Db::new(-120.0)),
    );
}

#[test]
fn a_ring_out_longer_than_the_silence_is_never_reported_as_idle() {
    // A room of 1 rings for over 8 s; the silence is 4 s.
    let (node, _) = reverb::<f64>(1.0, 0.0);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, 3_000),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_freeverb_never_reports_idle_while_a_control_input_has_sound() {
    for input in 0..5 {
        let (node, _) = reverb::<f64>(0.0, 0.0);
        let mut steps = ring_script(1, 0);
        steps.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence)
                .with_control(input, Source::Noise(0.0001));
            600
        ]);
        let rendered = render_honouring_idle(
            Instance::new(node),
            SHAPE,
            config_at(SampleRate::HZ_8000),
            &steps,
        );
        assert_eq!(
            (rendered.skipped, rendered.reported),
            (0, 0),
            "control input {input}"
        );
    }
}

#[test]
fn a_freeverb_never_reports_idle_while_its_input_has_sound() {
    let (node, _) = reverb::<f64>(0.0, 0.0);
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 3_500];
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
    // At 8 kHz the dsp's tail of this reverb to 120 dB is 35293 frames, 552 calls: the silences
    // are longer than it.
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(1_000));
    steps.extend(sound(3));
    steps.extend(silence(1_000));
    for map in [ChannelMap::STEREO, ChannelMap::MONO] {
        let summary = idle_is_honest(
            || {
                let (node, controls) = Freeverb::<f32>::new(map);
                controls.room.store(Mix::new(0.1).unwrap());
                controls.damp.store(Mix::new(0.1).unwrap());
                controls.pre_delay.store(Seconds::new(0.01));
                Instance::new(node)
            },
            SHAPE,
            config_at(SampleRate::HZ_8000),
            &steps,
        )
        .unwrap();
        assert!(
            summary.skipped > 100,
            "the reverb was skipped in {} blocks",
            summary.skipped
        );
    }
}

#[test]
fn a_pre_delay_written_while_the_reverb_is_skipped_glides_from_the_block_that_wakes_it() {
    // The pre-delay is 0 while the reverb rings out and is skipped, and 960 frames from block 3 400,
    // where the write wakes it: the delay grows by an eighth of a frame per frame from there, as in a
    // reverb called all along. The impulse of block 3 501, 6464 frames after the write, leaves the
    // pre-delay x frames later where x = (6464 + x) / 8, 923 frames, and the comb 1215 after that.
    // A pre-delay taken at once would give 960 + 1215.
    let impulse = 64 * 3_501;
    let mut steps = ring_script(1, 3_500);
    steps.push(InputBlock::new(
        BLOCK,
        Source::Impulse(impulse as u64),
        Source::Silence,
    ));
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        100
    ]);
    let (node, controls) = reverb::<f64>(0.0, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 3_400 {
            controls.pre_delay.store(Seconds::new(960.0 / RATE));
        }
    });
    let out = tutti_nodes_contract::played_unwired(instance, SHAPE, &steps);
    let left = channel(&out, BLOCK, 2, 0);
    let after = first_nonzero(&left[impulse..]);
    assert_eq!(after, Some(923 + 1_215));
}

#[test]
fn a_room_written_while_the_reverb_is_skipped_is_heard_from_the_first_call_after_it() {
    // The room is 0 while the reverb rings out and is skipped, 1 after block 3_400, and an impulse
    // follows: the response is the room 1's from its first frame, not a ramp from 0.
    let steps = |impulse: bool| {
        let mut script = ring_script(1, 3_500);
        script.push(InputBlock::new(
            BLOCK,
            if impulse {
                Source::Impulse(64 * 3_501)
            } else {
                Source::Silence
            },
            Source::Silence,
        ));
        script.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence);
            200
        ]);
        script
    };
    let play = |room_after: f64| {
        let (node, controls) = reverb::<f64>(0.0, 0.0);
        let instance = Instance::new(node).with_tweak(move |block| {
            if block == 3_400 {
                controls.room.store(Mix::new(room_after).unwrap());
            }
        });
        let out = tutti_nodes_contract::played_unwired(instance, SHAPE, &steps(true));
        tutti_nodes_contract::channel(&out, BLOCK, 2, 0)
    };
    let (zero, one) = (play(0.0), play(1.0));
    // The first sound after the second impulse is the shortest comb at either room; the second
    // trip of that comb differs by the gain 0.7 against 0.98.
    let at = 64 * 3_501 + 1_215;
    assert_near(zero[at], 0.015, 1e-8, "the first echo at room 0");
    assert_near(one[at], 0.015, 1e-8, "the first echo at room 1");
    let second = at + 1_215;
    assert_near(
        zero[second] / zero[at],
        0.7,
        0.2,
        "the second echo at room 0",
    );
    assert_near(
        one[second] / one[at],
        0.98,
        0.2,
        "the second echo at room 1",
    );
}

/// A mono Freeverb at its defaults whose `frozen` setting is written at output frame `freeze_at`.
fn freezing<F: Float>(freeze_at: Option<u64>) -> Instance<F> {
    let (node, controls) = Freeverb::<F>::new(ChannelMap::MONO);
    let instance = Instance::new(node);
    match freeze_at {
        Some(frame) => instance.with_tweak_at(frame, move || controls.frozen.store(true)),
        None => instance,
    }
}

#[test]
fn a_freeze_written_inside_a_stretch_is_taken_at_the_next_grid_point_and_holds_the_sound() {
    freeze::a_write_is_taken_at_the_next_grid_point(freezing::<f64>, SHAPE, 2);
}

#[test]
fn a_freeze_written_while_the_freeverb_is_skipped_is_heard_from_the_first_call_after_it() {
    freeze::a_write_while_skipped_is_heard_from_the_first_call_after_it(
        freezing::<f32>,
        SampleRate::HZ_8000,
        SHAPE,
        2,
    );
}

#[test]
fn silence_counted_while_frozen_does_not_cut_the_ring_after_a_thaw() {
    // At 8 kHz, noise, then a freeze and 1000 blocks of silence (64000 frames, over the 57035 of
    // the dsp's tail of the thawed reverb to 120 dB), then a thaw: the reverb still keeps its sound
    // and rings from there, so the blocks after the thaw are not zero, and the node has reported
    // idle in none of the blocks.
    let freeze_at = 3 * BLOCK as u64;
    let thaw_at = (3 + 1_000) * BLOCK as u64;
    let (node, controls) = Freeverb::<f64>::new(ChannelMap::MONO);
    let instance = Instance::new(node)
        .with_tweak_at(freeze_at, {
            let controls = controls.clone();
            move || controls.frozen.store(true)
        })
        .with_tweak_at(thaw_at, move || controls.frozen.store(false));
    let mut script = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 3];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        1_100
    ]);
    let rendered = render_honouring_idle(instance, SHAPE, config_at(SampleRate::HZ_8000), &script);
    assert_eq!(rendered.skipped, 0, "a frozen reverb is never skipped");
    assert_eq!(rendered.reported, 0, "the reverb is ringing, not rung out");
    let after_thaw = &rendered.blocks[3 + 1_001..3 + 1_011];
    let peak = after_thaw
        .iter()
        .flatten()
        .fold(0.0, |peak: f64, y| peak.max(y.abs()));
    assert!(peak > 1e-3, "{peak:e}");
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_when_the_room_moves_in_the_skip()
{
    // The room and the damping written in the middle of the silence, after the node has reported:
    // the call after the skip takes them at once, and the chunk count and the ramps are where the
    // frames of silence would have left them (`Freeverb::advance`).
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(1_000));
    steps.extend(sound(3));
    steps.extend(silence(1_000));
    let summary = idle_is_honest(
        || {
            let (node, controls) = Freeverb::<f32>::new(ChannelMap::MONO);
            controls.room.store(Mix::new(0.1).unwrap());
            controls.damp.store(Mix::new(0.1).unwrap());
            Instance::new(node).with_tweak_at(64 * 800 + 37, move || {
                controls.room.store(Mix::new(0.7).unwrap());
                controls.damp.store(Mix::new(0.4).unwrap());
            })
        },
        SHAPE,
        config_at(SampleRate::HZ_8000),
        &steps,
    )
    .unwrap();
    assert!(
        summary.skipped > 300,
        "the reverb was skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_frozen_freeverb_with_sound_in_it_is_never_idle() {
    freeze::a_frozen_reverb_with_sound_in_it_is_never_idle(freezing::<f32>, SHAPE);
}

#[test]
fn a_skip_that_is_not_a_whole_number_of_chunks_gives_the_bits_of_running_the_silence() {
    // Blocks of 17 frames put the skipped stretch off the reverb's chunks of 32 frames: the chunk
    // count moves on by the frames skipped (`Freeverb::advance`), and the first sound after it lands
    // where running the silence puts it. The sound returns with the control inputs moving, so that
    // the ramps of the design run.
    let sound = |n| vec![InputBlock::new(17, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(17, Source::Silence, Source::Silence); n];
    let mut steps = sound(40);
    steps.extend(silence(3_000));
    steps.extend(vec![
        InputBlock::new(
            17,
            Source::Noise(0.5),
            Source::Noise(0.5)
        );
        200
    ]);
    steps.extend(silence(3_000));
    let summary = idle_is_honest(
        || {
            let (node, controls) = Freeverb::<f64>::new(ChannelMap::STEREO);
            controls.room.store(Mix::new(0.1).unwrap());
            controls.damp.store(Mix::new(0.1).unwrap());
            Instance::new(node)
        },
        SHAPE,
        config_at(SampleRate::HZ_8000),
        &steps,
    )
    .unwrap();
    assert!(
        summary.skipped > 700,
        "the reverb was skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_freeverb_first_called_mid_stream_counts_its_chunks_from_frame_0() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(reverb::<f64>(0.5, 0.5).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

/// The stage moves the reach of its pre-delay on over skipped frames: a pre-delay that glided away
/// while the reverb was skipped adds nothing to the tail of what comes after.
#[test]
fn a_pre_delay_that_glided_away_while_skipped_adds_nothing_to_the_next_tail() {
    let impulse = 64 * 5_001;
    let mut steps = ring_script(1, 5_000);
    let before = steps.len() + 1;
    steps.push(InputBlock::new(
        BLOCK,
        Source::Impulse(impulse as u64),
        Source::Silence,
    ));
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        3_000
    ]);
    // The blocks the reverb is called for from the impulse on, with a pre-delay of `frames` frames
    // until block 3 400, long after it has rung out, and none after it.
    let called = |frames: f64| {
        let skipped = |steps: &[InputBlock]| {
            let (node, controls) = reverb::<f64>(0.0, 0.0);
            controls.pre_delay.store(Seconds::new(frames / RATE));
            let instance = Instance::new(node).with_tweak(move |block| {
                if block == 3_400 {
                    controls.pre_delay.store(Seconds::ZERO);
                }
            });
            render_honouring_idle(instance, SHAPE, RenderConfig::default(), steps).skipped
        };
        let (all, head) = (skipped(&steps), skipped(&steps[..before - 1]));
        assert!(skipped(&steps[..3_400]) > 0, "the write lands in a skip");
        steps.len() - (before - 1) - (all - head)
    };
    // 9600 frames glide away in 76 800, 1200 blocks, ending before the impulse
    // of block 5 001.
    // To a block: a reach left a hair above none by the subtraction rounds up to a frame.
    let (glided, none) = (called(9_600.0), called(0.0));
    assert!(glided <= none + 1, "{glided} blocks against {none}");
}

#[test]
fn a_cell_written_before_a_first_call_past_frame_0_is_taken_at_once() {
    // The node is prepared with no pre-delay, 960 frames are written and it is first called far into
    // the stream, on an impulse: the first sound is the pre-delay's 960 frames and the comb's 1215
    // later, not at the end of a glide up from none.
    let (mut node, controls) = reverb::<f32>(0.0, 0.0);
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    controls.pre_delay.store(Seconds::new(960.0 / RATE));
    let mut left = Vec::new();
    for block in 0..60 {
        let mut signal = [0.0f32; BLOCK];
        if block == 0 {
            signal[0] = 1.0;
        }
        let [heard, _] = call(&mut rig, FAR + block * BLOCK as u64, &signal);
        left.extend(heard.into_iter().map(f64::from));
    }
    assert_eq!(first_nonzero(&left), Some(960 + 1_215));
}

#[test]
fn a_room_made_smaller_while_it_rings_goes_idle_after_the_ring_of_the_larger_one() {
    // A room of 0.7 is a loop gain of 0.7 * 0.28 + 0.7 = 0.896 and its longest comb is 1617 frames
    // at 44.1 kHz, 1760 at 48 kHz: 120 dB is 126 passes, 3459 blocks of 64. The lines were fed at
    // that gain, so the room of 0.1 written at the last loud frame does not shorten the wait. The
    // figure also allows for the echoes of the other combs adding, which three times covers.
    let (node, controls) = reverb::<f64>(0.7, 0.0);
    let loud = 8;
    let instance = Instance::new(node).with_tweak_at((loud * BLOCK) as u64, move || {
        controls.room.store(Mix::new(0.1).unwrap());
    });
    let script = ring_script(loud, 12_000);
    let rendered = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script);
    let called = script.len() - loud - rendered.skipped;
    assert!(
        (3_459..=3 * 3_459).contains(&called),
        "{called} silent blocks before the node was skipped"
    );
}
