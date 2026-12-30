//! The feedback delay network: where the response starts, how long it rings in each band, the size,
//! the width and the level, the controls and their ranges, the checks every node passes and idle.

use crate::support::{
    BLOCK, FAR, RATE, assert_near, assert_reports_at_the_tail, blocks_after_rest, call, channel,
    config_at, correlation, first_nonzero, freeze, impulse_response, noise_at, played,
    played_with_a_write_in_a_skip, schroeder_t60,
};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_reverb::{FdnControls as DspControls, FdnLayout, FdnReverb, MaxDecay};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::frames_to_rest;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_reverb::{Fdn, FdnControls};
use tutti_units::{Db, Hz, Mix, SampleRate, Samples, Seconds, StereoWidth, Tail};

/// One signal input and the low, mid, high, size, diffusion, depth, rate, pre-delay, width and wet
/// control inputs.
const SHAPE: Shape = Shape::new(1, 10);

/// A mono network of eight lines at the decays `low`, `mid` and `high` in seconds, and its cells.
fn network<F: Float>(low: f64, mid: f64, high: f64) -> (Fdn<F>, FdnControls) {
    let (node, controls) = Fdn::new(
        ChannelMap::MONO,
        8,
        MaxDecay::new(Seconds::new(20.0)).unwrap(),
    );
    controls.low.store(Seconds::new(low));
    controls.mid.store(Seconds::new(mid));
    controls.high.store(Seconds::new(high));
    (node, controls)
}

/// The two output channels of `frames` frames of the response of a mono network.
fn response(node: Fdn<f64>, frames: usize) -> Vec<Vec<f64>> {
    impulse_response(node, SHAPE, 2, frames)
}

/// The energy of both channels, summed frame by frame, as one response for the decay curve.
fn both(out: &[Vec<f64>]) -> Vec<f64> {
    out[0]
        .iter()
        .zip(&out[1])
        .map(|(l, r)| (l * l + r * r).sqrt())
        .collect()
}

#[test]
fn the_ports_are_the_signal_then_the_ten_control_inputs_then_the_output() {
    let (mut node, _) = Fdn::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    let mut want = vec![ChannelMap::STEREO];
    want.extend([ChannelMap::MONO; 10]);
    assert_eq!(maps, want);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

#[test]
fn the_network_is_not_latency() {
    let (mut node, _) = network::<f32>(2.0, 2.0, 2.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn the_first_sound_is_the_shortest_line_at_the_size_with_the_input_and_output_gains() {
    // The shortest of the table is 1031 frames at 44.1 kHz, 1122 at 48 kHz at a size of one half. The
    // impulse enters with `1 / sqrt(8)` and the two channels share the eight lines, so the line
    // leaves the left channel scaled by `sqrt(2 / 8)`.
    let (node, _) = network::<f64>(2.0, 2.0, 2.0);
    let out = response(node, 2_000);
    assert_eq!(first_nonzero(&out[0]), Some(1_122));
    assert_near(
        out[0][1_122],
        0.5 / 8f64.sqrt(),
        1e-12,
        "the first sound of the left channel",
    );
}

#[test]
fn a_size_scales_every_line_from_half_to_one_and_a_half_times() {
    for (size, first) in [(0.0, 561), (1.0, 1_683)] {
        let (node, controls) = network::<f64>(2.0, 2.0, 2.0);
        controls.size.store(Mix::new(size).unwrap());
        let out = response(node, 2_000);
        assert_eq!(first_nonzero(&out[0]), Some(first), "size {size}");
    }
}

#[test]
fn the_pre_delay_moves_the_first_sound_by_exactly_its_frames() {
    for frames in [1.0, 100.0, 480.0, 2_400.0] {
        let (node, controls) = network::<f64>(2.0, 2.0, 2.0);
        controls.pre_delay.store(Seconds::new(frames / RATE));
        let out = response(node, 4_000);
        assert_eq!(
            first_nonzero(&out[0]),
            Some(1_122 + frames as usize),
            "{frames} frames of pre-delay"
        );
    }
}

#[test]
fn the_wet_level_scales_the_first_sound_by_its_decibels() {
    for db in [-20.0, -6.0, 6.0, 12.0] {
        let (node, controls) = network::<f64>(2.0, 2.0, 2.0);
        controls.wet.store(Db::new(db));
        let out = response(node, 1_200);
        assert_near(
            out[0][1_122],
            0.5 / 8f64.sqrt() * 10f64.powf(db / 20.0),
            1e-12,
            &format!("{db} dB"),
        );
    }
}

#[test]
fn the_energy_falls_60_db_in_the_decay_time() {
    // With the three bands at one time the network falls 60 dB in that time: the curve of the
    // response, summed over both channels, reaches -60 dB within 5 percent of it.
    for decay in [0.5, 1.0, 2.0, 4.0] {
        let (node, _) = network::<f64>(decay, decay, decay);
        let out = response(node, (3.0 * decay * RATE) as usize + 1);
        let t60 = schroeder_t60(&both(&out));
        assert_near(t60 / decay, 1.0, 0.05, &format!("{decay} s"));
    }
}

#[test]
fn a_mid_or_a_high_longer_than_the_band_before_it_is_read_as_that_band() {
    // The bands fall in order: a mid of 8 s over a low of 1 s is read as 1 s, and a high of 4 s over
    // a mid of 8 s then as 1 s too, so the whole network falls in 1 s.
    let (node, _) = network::<f64>(1.0, 8.0, 4.0);
    let out = response(node, 3 * 48_000);
    assert_near(schroeder_t60(&both(&out)) / 1.0, 1.0, 0.05, "t60 over 1 s");
}

#[test]
fn a_decay_above_the_longest_reads_as_the_longest() {
    let (node, controls) = Fdn::<f64>::new(
        ChannelMap::MONO,
        8,
        MaxDecay::new(Seconds::new(1.0)).unwrap(),
    );
    for decay in [&controls.low, &controls.mid, &controls.high] {
        decay.store(Seconds::new(5.0));
    }
    let out = response(node, 3 * 48_000);
    assert_near(schroeder_t60(&both(&out)), 1.0, 0.05, "t60 at the longest");
}

#[test]
fn a_decay_input_adds_seconds_to_the_three_bands() {
    // Cells of 0.5 s and 1.5 s on each decay input make 2 s.
    let (node, _) = network::<f64>(0.5, 0.5, 0.5);
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        3 * 48_000 / BLOCK
    ]);
    for step in &mut script {
        for input in 0..3 {
            *step = step.with_control(input, Source::Constant(1.5));
        }
    }
    let out = played(Instance::new(node), SHAPE, &script);
    let (left, right) = (channel(&out, BLOCK, 2, 0), channel(&out, BLOCK, 2, 1));
    assert_near(
        schroeder_t60(&both(&[left, right])),
        2.0,
        0.2,
        "t60 at 0.5 s and 1.5 s",
    );
}

#[test]
fn a_width_of_zero_makes_the_two_channels_the_same_signal() {
    let (node, controls) = network::<f64>(1.0, 1.0, 1.0);
    controls.width.store(StereoWidth::MONO);
    let out = response(node, 20_000);
    assert!(out[0].iter().any(|&y| y != 0.0));
    assert_eq!(out[0], out[1], "the channels are one signal");
}

#[test]
fn a_width_of_one_leaves_the_channels_nearly_uncorrelated() {
    // The two channels sum different lines of the network: their correlation at lag 0 is under 0.2.
    let (node, _) = network::<f64>(1.0, 1.0, 1.0);
    let out = response(node, 2 * 48_000);
    let rho = correlation(&out[0], &out[1]);
    assert!(rho.abs() < 0.2, "correlation {rho}");
}

/// A network whose cells move before every block, so a check also covers cells that change, in blocks
/// where the control inputs are silent and where they are not.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Fdn::<F>::new(map, 8, MaxDecay::DEFAULT);
    Instance::new(node).with_tweak(move |block| {
        let seconds = |n: usize| Seconds::new(0.4 + 0.3 * (n % 5) as f64);
        controls.low.store(seconds(block + 4));
        controls.mid.store(seconds(block + 2));
        controls.high.store(seconds(block));
        controls
            .size
            .store(Mix::new(0.1 * (block % 11) as f64).unwrap());
        controls
            .diffusion
            .store(Mix::new(0.25 * (block % 5) as f64).unwrap());
        controls
            .depth
            .store(Mix::new(0.2 * (block % 6) as f64).unwrap());
        controls.rate.store(Hz::new(0.1 + 0.4 * (block % 9) as f64));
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
    // The first response of a network is a line's trip after the impulse, so the latency check,
    // which needs it at the first frame, is not one of them.
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_network_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_network_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_network_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_network_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_network_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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
const WIDTH_BOUND: f64 = 1e-3;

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
fn the_output_is_the_networks_until_the_ring_out_is_over_and_exact_zero_after_it() {
    let (node, _) = network::<f64>(0.5, 0.5, 0.5);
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
    assert!(heard[..first_skipped].iter().any(|&y| y != 0.0));
}

#[test]
fn a_network_reports_idle_when_the_dsps_tail_to_the_floor_has_run() {
    let longest = MaxDecay::new(Seconds::new(20.0)).unwrap();
    let layout = FdnLayout::tuned(SampleRate::new(12_000.0).unwrap(), 8)
        .with_width(ChannelCount::STEREO)
        .with_max_decay(longest);
    let mut dsp = FdnReverb::<f64>::new(&layout, SampleRate::new(12_000.0).unwrap()).unwrap();
    let mut aim = DspControls::DEFAULT;
    aim.low = Some(Seconds::new(0.5));
    aim.mid = aim.low;
    aim.high = aim.low;
    aim.depth = Mix::DRY;
    dsp.retarget_clamped(&aim);
    dsp.jump_to_target();
    let (node, controls) = network::<f64>(0.5, 0.5, 0.5);
    controls.size.store(aim.size);
    controls.diffusion.store(aim.diffusion);
    controls.depth.store(aim.depth);
    controls.rate.store(aim.rate);
    assert_reports_at_the_tail(
        Instance::new(node),
        SHAPE,
        SampleRate::new(12_000.0).unwrap(),
        dsp.tail(Db::new(-120.0)),
    );
}

#[test]
fn a_ring_out_longer_than_the_silence_is_never_reported_as_idle() {
    // A decay of 20 s rings for far longer than the 4 s of silence.
    let (node, _) = network::<f64>(20.0, 20.0, 20.0);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, 3_000),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_network_never_reports_idle_while_a_control_input_has_sound() {
    for input in 0..10 {
        let (node, _) = network::<f64>(0.5, 0.5, 0.5);
        let mut steps = ring_script(1, 0);
        steps.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence)
                .with_control(input, Source::Noise(0.0001));
            600
        ]);
        let rendered = render_honouring_idle(
            Instance::new(node),
            SHAPE,
            config_at(SampleRate::new(12_000.0).unwrap()),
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
fn a_network_never_reports_idle_while_its_input_has_sound() {
    let (node, _) = network::<f64>(0.5, 0.5, 0.5);
    let all_loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 3_000];
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &all_loud,
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_while_the_lines_are_modulated() {
    // A skipped call moves the modulation's phase on by the frames it skipped, so the call after a
    // skip and the call after the same silence rendered start at the same phase.
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(600));
    steps.extend(sound(3));
    steps.extend(silence(600));
    for (map, depth) in [
        (ChannelMap::STEREO, 1.0),
        (ChannelMap::MONO, 0.3),
        (ChannelMap::MONO, 0.0),
    ] {
        let summary = idle_is_honest(
            || {
                let (node, controls) = Fdn::<f32>::new(map, 8, MaxDecay::DEFAULT);
                for decay in [&controls.low, &controls.mid, &controls.high] {
                    decay.store(Seconds::new(0.4));
                }
                controls.depth.store(Mix::new(depth).unwrap());
                controls.rate.store(Hz::new(2.0));
                controls.pre_delay.store(Seconds::new(0.01));
                Instance::new(node)
            },
            SHAPE,
            config_at(SampleRate::new(12_000.0).unwrap()),
            &steps,
        )
        .unwrap();
        assert!(
            summary.skipped > 100,
            "depth {depth}: the network was skipped in {} blocks",
            summary.skipped
        );
    }
}

#[test]
fn a_size_written_while_the_network_is_skipped_glides_from_the_block_that_wakes_it() {
    // A size moves a line half a frame in 32. The write at block 3 400 wakes the skipped network and
    // the lines move from there, as in a network called all along: the impulse of block 3 501 comes
    // out of the shortest line 1242 frames later, the line's 1122 and a frame for each 64 of the
    // 6464 + 1242 frames since the write, and not at the 1683 of a size of 1.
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
    let (node, controls) = network::<f64>(0.4, 0.4, 0.4);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 3_400 {
            controls.size.store(Mix::WET);
        }
    });
    let out = tutti_nodes_contract::played_unwired(instance, SHAPE, &steps);
    let left = channel(&out, BLOCK, 2, 0);
    assert_eq!(first_nonzero(&left[impulse..]), Some(1_242));
}

#[test]
fn a_decay_written_while_the_network_is_skipped_is_heard_in_full_from_the_first_call_after_it() {
    // The decay is 0.4 s while the network rings out and is skipped, 4 s after block 3 400, and an
    // impulse follows: the response falls 60 dB in 4 s from its first frame, not in a ramp from 0.4 s.
    let mut steps = ring_script(1, 3_500);
    steps.push(InputBlock::new(
        BLOCK,
        Source::Impulse(64 * 3_501),
        Source::Silence,
    ));
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        4_000
    ]);
    let make = || {
        let (node, controls) = network::<f64>(0.4, 0.4, 0.4);
        Instance::new(node).with_tweak(move |block| {
            if block == 3_400 {
                for decay in [&controls.low, &controls.mid, &controls.high] {
                    decay.store(Seconds::new(4.0));
                }
            }
        })
    };
    let out = played_with_a_write_in_a_skip(make, SHAPE, &steps, 3_400);
    let (left, right) = (channel(&out, BLOCK, 2, 0), channel(&out, BLOCK, 2, 1));
    let from = 64 * 3_501;
    let second = both(&[left[from..].to_vec(), right[from..].to_vec()]);
    assert_near(
        schroeder_t60(&second) / 4.0,
        1.0,
        0.05,
        "t60 of the second impulse",
    );
}

/// A mono Fdn at decays of 0.2 s whose `frozen` setting is written at output frame `freeze_at`.
fn freezing<F: Float>(freeze_at: Option<u64>) -> Instance<F> {
    let (node, controls) = Fdn::<F>::new(ChannelMap::MONO, 8, MaxDecay::DEFAULT);
    for decay in [&controls.low, &controls.mid, &controls.high] {
        decay.store(Seconds::new(0.2));
    }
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
fn a_freeze_written_while_the_fdn_is_skipped_is_heard_from_the_first_call_after_it() {
    freeze::a_write_while_skipped_is_heard_from_the_first_call_after_it(
        freezing::<f32>,
        SampleRate::new(12_000.0).unwrap(),
        SHAPE,
        2,
    );
}

#[test]
fn a_high_longer_than_the_mid_is_read_as_the_mid_and_the_network_still_moves() {
    // From three bands of 1 s, the mid is written to 0.5 s and the high to 0.7 s, which is over the
    // mid: the high reads as the mid, so the stream is that of the high written to 0.5 s. A network
    // that refused the pair would stay at 1 s.
    let play = |high: f64| {
        let (node, controls) = network::<f64>(1.0, 1.0, 1.0);
        let instance = Instance::new(node).with_tweak(move |block| {
            if block == 4 {
                controls.mid.store(Seconds::new(0.5));
                controls.high.store(Seconds::new(high));
            }
        });
        played(
            instance,
            SHAPE,
            &vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 64],
        )
    };
    let (past, equal) = (play(0.7), play(0.5));
    assert!(
        past.iter()
            .zip(&equal)
            .all(|(a, b)| a.to_bits() == b.to_bits()),
        "the streams differ"
    );
    let unmoved = {
        let (node, _) = network::<f64>(1.0, 1.0, 1.0);
        played(
            Instance::new(node),
            SHAPE,
            &vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 64],
        )
    };
    assert!(
        unmoved
            .iter()
            .zip(&equal)
            .any(|(a, b)| a.to_bits() != b.to_bits()),
        "the write moved nothing"
    );
}

/// The sample rate of the idle tests: low, so that a network that rings for seconds reaches exact
/// rest in a short render, and over twice the 4 kHz of the network's highest crossover.
fn low_rate() -> SampleRate {
    SampleRate::new(8_500.0).unwrap()
}

/// A mono network of one line of its shortest length at `decay` seconds in every band, its lines
/// modulated at the largest depth and rate, as the node and as the dsp's own runner, in `f32` at
/// `low_rate`.
fn modulated_network(decay: f64) -> (Fdn<f32>, FdnControls, FdnReverb<f32>) {
    let longest = MaxDecay::new(Seconds::new(60.0)).unwrap();
    let (node, controls) = Fdn::<f32>::new(ChannelMap::MONO, 1, longest);
    let mut aim = DspControls::DEFAULT;
    aim.low = Some(Seconds::new(decay));
    aim.mid = aim.low;
    aim.high = aim.low;
    aim.size = Mix::DRY;
    aim.depth = Mix::WET;
    aim.rate = Hz::new(5.0);
    for cell in [&controls.low, &controls.mid, &controls.high] {
        cell.store(Seconds::new(decay));
    }
    controls.size.store(Mix::DRY);
    controls.depth.store(Mix::WET);
    controls.rate.store(Hz::new(5.0));
    let layout = FdnLayout::tuned(low_rate(), 1)
        .with_width(ChannelCount::STEREO)
        .with_max_decay(longest);
    let mut bare = FdnReverb::<f32>::new(&layout, low_rate()).unwrap();
    bare.retarget_clamped(&aim);
    bare.jump_to_target();
    (node, controls, bare)
}

/// The frames the dsp's runner takes to reach rest after an impulse.
fn network_rest(bare: &mut FdnReverb<f32>) -> usize {
    frames_to_rest(
        bare,
        ChannelCount::MONO,
        ChannelCount::STEREO,
        |runner, block| runner.process(block).unwrap(),
        FdnReverb::is_at_rest,
        10_000_000,
    )
}

#[test]
fn a_network_reports_idle_when_its_modulated_lines_are_at_rest_before_the_tail_has_run() {
    // With the lines modulated, the dsp's tail to 120 dB is longer than the frames its own runner
    // takes to reach exactly 0 in `f32`: the node reports in the first call that ends at or after
    // the runner's rest and skips the calls after it.
    let (node, _, mut bare) = modulated_network(5.0);
    let Tail::Finite(tail) = bare.tail(Db::new(-120.0)) else {
        panic!("the network's tail is not finite");
    };
    let rest = network_rest(&mut bare);
    assert!(
        rest + 2 * BLOCK < tail.get(),
        "rest at {rest}, tail {}",
        tail.get()
    );
    let silent = tail.get().div_ceil(BLOCK) + 20;
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        config_at(low_rate()),
        &ring_script(1, silent),
    );
    let want = blocks_after_rest(rest, silent);
    assert!(
        (want - 2..=want + 2).contains(&rendered.skipped),
        "{} calls skipped, want {want} (at rest after {rest} frames, tail {})",
        rendered.skipped,
        tail.get()
    );
}

#[test]
fn a_network_whose_modulation_outruns_its_decay_has_no_proven_tail_and_reports_idle_at_rest() {
    // A decay of 13 s of the shortest line at the largest depth and rate: each trip loses less to
    // the decay than the modulation costs, the dsp proves no length for the ring-out (`Unknown`), so
    // the tail never reports, and the node reports when the runner is at rest.
    let (node, _, mut bare) = modulated_network(13.0);
    assert_eq!(bare.tail(Db::new(-120.0)), Tail::Unknown);
    let rest = network_rest(&mut bare);
    let silent = rest.div_ceil(BLOCK) + 100;
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        config_at(low_rate()),
        &ring_script(1, silent),
    );
    let want = blocks_after_rest(rest, silent);
    assert!(
        (want - 2..=want + 2).contains(&rendered.skipped),
        "{} calls skipped, want {want} (at rest after {rest} frames)",
        rendered.skipped
    );
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_when_the_lines_report_before_the_tail()
 {
    // The reports come from the lines' exact rest with the modulation on, so the phase is moved on
    // by the frames skipped, and a size written in the middle of the silence is taken from the first
    // call after the skip.
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(4_500));
    steps.extend(sound(3));
    steps.extend(silence(20));
    let summary = idle_is_honest(
        || {
            let (node, controls, _) = modulated_network(5.0);
            Instance::new(node).with_tweak_at(64 * 4_400, move || {
                controls.size.store(Mix::new(0.5).unwrap());
                controls.pre_delay.store(Seconds::new(0.02));
            })
        },
        SHAPE,
        config_at(low_rate()),
        &steps,
    )
    .unwrap();
    assert!(
        summary.skipped > 100,
        "the network was skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_frozen_network_with_sound_in_it_is_never_idle() {
    freeze::a_frozen_reverb_with_sound_in_it_is_never_idle(freezing::<f32>, SHAPE);
}

#[test]
fn a_network_first_called_mid_stream_modulates_at_the_graphs_phase() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || {
                let (node, controls) = network::<f64>(2.0, 2.0, 2.0);
                controls.depth.store(Mix::WET);
                Instance::new(node)
            },
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn a_rate_written_before_a_first_call_past_frame_0_has_run_since_frame_0() {
    // The frames before a node was there ran on its cells: a network prepared at one rate of
    // modulation and written another before it is first called, far into the stream, is at the
    // phase of one prepared at the written rate.
    let network_at = |rate: f64| {
        let (node, controls) = network::<f32>(2.0, 2.0, 2.0);
        controls.depth.store(Mix::WET);
        controls.rate.store(Hz::new(rate));
        (node, controls)
    };
    let (mut written, controls) = network_at(0.5);
    let mut written = NodeRig::prepare(&mut written, RenderConfig::default()).unwrap();
    controls.rate.store(Hz::new(3.0));
    let (mut built, _controls) = network_at(3.0);
    let mut built = NodeRig::prepare(&mut built, RenderConfig::default()).unwrap();
    let mut sound = false;
    for block in 0..FAR_BLOCKS {
        let at = FAR + block * BLOCK as u64;
        let signal = noise_at(at, BLOCK);
        let got = call(&mut written, at, &signal);
        assert_eq!(got, call(&mut built, at, &signal), "block {block}");
        sound |= got.iter().flatten().any(|&y| y != 0.0);
    }
    assert!(sound, "the network is heard");
}

/// The frames read after a call far into the stream: many round trips of the network's lines.
const FAR_BLOCKS: u64 = 256;

/// The bits the node plays from graph frame `start`, against those of the dsp's runner `bare`.
fn assert_plays_as(rig: &mut NodeRig<f32>, start: u64, bare: &mut FdnReverb<f32>) {
    let mut sound = false;
    for block in 0..FAR_BLOCKS {
        let at = start + block * BLOCK as u64;
        let signal = noise_at(at, BLOCK);
        let got = call(rig, at, &signal);
        let mut want = vec![0.0f32; 2 * BLOCK];
        let mut io = Block::new(
            Planes::mono(&signal),
            PlanesMut::new(&mut want, ChannelCount::STEREO).unwrap(),
        )
        .unwrap();
        bare.process(&mut io).unwrap();
        for (c, (got, want)) in got.iter().zip(want.chunks(BLOCK)).enumerate() {
            for (i, (a, b)) in got.iter().zip(want).enumerate() {
                assert_eq!(
                    a.to_bits(),
                    b.to_bits(),
                    "channel {c}, frame {}",
                    at + i as u64
                );
                sound |= *b != 0.0;
            }
        }
    }
    assert!(sound, "the network played nothing");
}

#[test]
fn a_network_first_called_far_into_the_stream_is_moved_on_by_every_frame_before_it() {
    let (mut node, _, mut bare) = modulated_network(5.0);
    let mut rig = NodeRig::prepare(&mut node, config_at(low_rate())).unwrap();
    bare.advance(Samples::new(FAR as usize));
    assert_plays_as(&mut rig, FAR, &mut bare);
}

#[test]
fn a_network_resumed_after_a_long_skip_is_moved_on_by_every_frame_skipped() {
    // The first call is silent, so the network is at rest and reports idle in it; the next call is
    // far later, as after that many skipped frames.
    let (mut node, _, mut bare) = modulated_network(5.0);
    let mut rig = NodeRig::prepare(&mut node, config_at(low_rate())).unwrap();
    let silence = [0.0f32; BLOCK];
    call(&mut rig, 0, &silence);
    assert!(rig.has_reported_idle());
    bare.advance(Samples::new(BLOCK + FAR as usize));
    assert_plays_as(&mut rig, BLOCK as u64 + FAR, &mut bare);
}
