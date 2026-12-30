//! The spring: where the response starts, how long it rings, each channel's own spring, the level,
//! the controls and their ranges, the checks every node passes and idle.

use crate::support::{
    BLOCK, RATE, assert_near, assert_reports_at_the_tail, blocks_after_rest, channel, config_at,
    first_nonzero, impulse_response, played, played_with_a_write_in_a_skip, schroeder_t60,
};
use tutti_buffers::ChannelCount;
use tutti_buffers::{ChannelMap, Float, MAX_CHANNELS, MaxBlock};
use tutti_dsp_reverb::{MaxDecay, SpringControls as DspControls, SpringLayout, SpringReverb};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::frames_to_rest;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_reverb::{Spring, SpringControls};
use tutti_units::{Db, Hz, Mix, SampleRate, Samples, Seconds, Tail};

/// One signal input and the decay, tone, dispersion, pre-delay and wet control inputs.
const SHAPE: Shape = Shape::new(1, 5);

/// The loop of the default layout, 40 ms, in frames at 48 kHz.
const LOOP: usize = 1_920;

/// The frames the 40 stages of the default layout add at a dispersion of 0: each is a delay of 4.
const CHIRP: usize = 40 * 4;

/// A mono spring of the default layout at `decay` seconds and the tone at Nyquist (no filter), and
/// its cells.
fn spring<F: Float>(decay: f64, dispersion: f64) -> (Spring<F>, SpringControls) {
    let (node, controls) = Spring::new(ChannelMap::MONO, SpringLayout::DEFAULT);
    controls.decay.store(Seconds::new(decay));
    controls.tone.store(Hz::new(24_000.0));
    controls.dispersion.store(Mix::new(dispersion).unwrap());
    (node, controls)
}

fn response(node: Spring<f64>, frames: usize) -> Vec<f64> {
    impulse_response(node, SHAPE, 1, frames).remove(0)
}

#[test]
fn the_ports_are_the_signal_then_the_five_control_inputs_then_the_output() {
    let (mut node, _) = Spring::<f32>::new(ChannelMap::STEREO, SpringLayout::DEFAULT);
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
}

/// The pre-delay has room for [`MAX_CHANNELS`], so a wider spring is refused and does not panic.
#[test]
fn more_channels_than_a_delay_has_are_refused() {
    let most = u16::try_from(MAX_CHANNELS).unwrap();
    for (channels, fits) in [(most, true), (most + 1, false)] {
        let map = ChannelMap::default_for(ChannelCount::from_count(channels));
        let (mut node, _) = Spring::<f32>::new(map, SpringLayout::DEFAULT);
        let prepared = prepare_alone(&mut node, &RenderConfig::default());
        assert_eq!(prepared.is_ok(), fits, "{channels} channels");
    }
}

#[test]
fn the_spring_is_not_latency() {
    let (mut node, _) = spring::<f32>(2.0, 1.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn the_first_echo_is_the_loop_and_the_stages_at_no_dispersion_and_the_loop_alone_at_full() {
    // At a dispersion of 0 each of the 40 stages of both cascades is a delay of 4 frames, so the echo
    // leaves a loop and 160 frames after the impulse; at 1 each all-pass has a direct term and the
    // first sound is at the loop.
    let out = response(spring::<f64>(2.0, 0.0).0, 3_000);
    assert_eq!(first_nonzero(&out), Some(LOOP + CHIRP));
    let out = response(spring::<f64>(2.0, 1.0).0, 3_000);
    assert_eq!(first_nonzero(&out), Some(LOOP));
}

#[test]
fn echo_k_has_the_loop_gain_of_a_trip_to_the_k() {
    // The loop gain makes a trip of the loop and the stages fall 60 dB in the decay: `10^(-3 trip /
    // (decay rate))`, and echo `k` (counting the first as 0) leaves `k + 1` trips after the impulse.
    let decay = 2.0;
    let trip = LOOP + CHIRP;
    let gain = 10f64.powf(-3.0 * trip as f64 / (decay * RATE));
    let out = response(spring::<f64>(decay, 0.0).0, 5 * trip);
    for k in 0..4 {
        assert_near(
            out[(k + 1) * trip],
            gain.powi(k as i32),
            1e-9,
            &format!("echo {k}"),
        );
    }
}

#[test]
fn the_pre_delay_moves_the_first_sound_by_exactly_its_frames() {
    for frames in [1.0, 100.0, 480.0, 2_400.0] {
        let (node, controls) = spring::<f64>(2.0, 0.0);
        controls.pre_delay.store(Seconds::new(frames / RATE));
        let out = response(node, 6_000);
        assert_eq!(
            first_nonzero(&out),
            Some(LOOP + CHIRP + frames as usize),
            "{frames} frames of pre-delay"
        );
    }
}

#[test]
fn the_wet_level_scales_the_first_echo_by_its_decibels() {
    for db in [-20.0, -6.0, 6.0, 12.0] {
        let (node, controls) = spring::<f64>(2.0, 0.0);
        controls.wet.store(Db::new(db));
        let out = response(node, 3_000);
        assert_near(
            out[LOOP + CHIRP],
            10f64.powf(db / 20.0),
            1e-9,
            &format!("{db} dB"),
        );
    }
}

#[test]
fn the_wet_level_at_the_floor_is_silence() {
    let (node, controls) = spring::<f64>(2.0, 1.0);
    controls.wet.store(Db::FLOOR);
    assert!(response(node, 6_000).iter().all(|&y| y == 0.0));
}

#[test]
fn with_no_dispersion_the_energy_falls_60_db_in_the_decay_to_within_a_trip() {
    let trip = (LOOP + CHIRP) as f64 / RATE;
    for decay in [0.5, 1.0, 2.0] {
        let out = response(spring::<f64>(decay, 0.0).0, (4.0 * decay * RATE) as usize);
        assert_near(schroeder_t60(&out), decay, trip, &format!("{decay} s"));
    }
}

#[test]
fn with_dispersion_the_energy_falls_60_db_in_no_more_than_the_decay_and_a_larger_dispersion_in_less()
 {
    // The decay is the time of the slowest trip; the chirp's faster trips fall sooner.
    for decay in [0.5, 1.0, 2.0] {
        let t60 = |dispersion| {
            schroeder_t60(&response(
                spring::<f64>(decay, dispersion).0,
                (4.0 * decay * RATE) as usize,
            ))
        };
        let (half, full) = (t60(0.5), t60(1.0));
        assert!(full < half && half <= decay, "{full} < {half} <= {decay}");
    }
}

#[test]
fn a_decay_input_adds_seconds_to_the_cell() {
    // A cell of 0.5 s and 0.5 s on the decay input make 1 s.
    let (node, _) = spring::<f64>(0.5, 0.0);
    let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        4 * 48_000 / BLOCK
    ]);
    for step in &mut script {
        *step = step.with_control(0, Source::Constant(0.5));
    }
    let out = played(Instance::new(node), SHAPE, &script);
    let trip = (LOOP + CHIRP) as f64 / RATE;
    assert_near(
        schroeder_t60(&out),
        1.0,
        trip + 0.02,
        "t60 at 0.5 s and 0.5 s",
    );
}

#[test]
fn each_channel_is_its_own_spring() {
    // An impulse on the right channel only comes out of the right channel only.
    let (node, _) = Spring::<f64>::new(ChannelMap::STEREO, SpringLayout::DEFAULT);
    let steps = vec![InputBlock::new(BLOCK, Source::ImpulseOn(1, 0), Source::Silence); 100];
    let out = played(Instance::new(node), Shape::new(1, 5), &steps);
    let (left, right) = (channel(&out, BLOCK, 2, 0), channel(&out, BLOCK, 2, 1));
    assert!(left.iter().all(|&y| y == 0.0), "the left channel is silent");
    assert!(right.iter().any(|&y| y != 0.0));
}

/// The loudest sample the node writes over an impulse and 3 s of silence while the renderer skips
/// it whenever it reports idle, with the pre-delay cell at `before` and moved to `after` at block 1.
fn loudest_after_the_pre_delay(before: f64, after: f64) -> f64 {
    let (node, controls) = spring::<f64>(0.05, 0.0);
    controls.pre_delay.store(Seconds::new(before));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.pre_delay.store(Seconds::new(after));
        }
    });
    let rendered = render_honouring_idle(
        instance,
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, 2_300),
    );
    rendered
        .blocks
        .iter()
        .flatten()
        .fold(0.0f64, |peak, y| peak.max(y.abs()))
}

#[test]
fn a_pre_delay_longer_than_the_springs_tail_is_not_cut_off_by_the_report() {
    // A decay of 50 ms rings for well under the 0.4 s of the pre-delay: a report that counted the
    // spring's tail alone would come before the impulse had left the pre-delay and clear it. The
    // first echo of the spring is `1`, at the pre-delay and the loop and the stages.
    let peak = loudest_after_the_pre_delay(0.4, 0.4);
    assert_near(peak, 1.0, 1e-9, "the first echo");
}

#[test]
fn a_pre_delay_written_down_keeps_the_longer_delay_in_the_tail_while_it_glides() {
    // The delay is 0.4 s when the impulse enters and 0 from the next block; it glides down at an
    // eighth of a frame per frame, so the impulse is still in the line long after the cell reads 0
    // (it leaves near frame 17000), and a tail that followed the cell would report and clear it
    // before then. The impulse is read between two frames, so the first echo is split over two.
    let peak = loudest_after_the_pre_delay(0.4, 0.0);
    assert!(
        peak > 0.4,
        "the first echo was cut off: the loudest sample is {peak}"
    );
}

/// A spring whose cells move before every block, so a check also covers cells that change, in blocks
/// where the control inputs are silent and where they are not.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Spring::<F>::new(map, SpringLayout::DEFAULT);
    Instance::new(node).with_tweak(move |block| {
        controls
            .decay
            .store(Seconds::new(0.4 + 0.3 * (block % 5) as f64));
        controls
            .tone
            .store(Hz::new(500.0 + 3_000.0 * (block % 7) as f64));
        controls
            .dispersion
            .store(Mix::new(0.25 * (block % 5) as f64).unwrap());
        controls
            .pre_delay
            .store(Seconds::new(0.0005 * (block % 7) as f64));
        controls.wet.store(Db::new(-3.0 * (block % 3) as f64));
    })
}

fn every_check<F: Float>(map: ChannelMap) {
    // The first response of a spring is its loop after the impulse, so the latency check, which needs
    // it at the first frame, is not one of them.
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_spring_passes_the_checks_at_f32_mono() {
    every_check::<f32>(ChannelMap::MONO);
}

#[test]
fn the_spring_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_spring_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_spring_passes_the_checks_at_f64_stereo() {
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn the_spring_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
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
/// move.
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
fn the_output_is_the_springs_until_the_ring_out_is_over_and_exact_zero_after_it() {
    let (node, _) = spring::<f64>(0.2, 1.0);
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
    let first_skipped = heard.len() - rendered.skipped * BLOCK;
    assert!(heard[first_skipped..].iter().all(|y| y.to_bits() == 0));
    assert!(heard[..first_skipped].iter().any(|&y| y != 0.0));
}

#[test]
fn a_spring_reports_idle_when_the_dsps_tail_to_the_floor_has_run() {
    let mut dsp = SpringReverb::<f64>::new(&SpringLayout::DEFAULT, SampleRate::HZ_8000).unwrap();
    dsp.retarget_clamped(&DspControls {
        decay: Some(Seconds::new(0.2)),
        tone: Hz::new(24_000.0),
        dispersion: Mix::DRY,
    });
    dsp.jump_to_target();
    let (node, _) = spring::<f64>(0.2, 0.0);
    assert_reports_at_the_tail(
        Instance::new(node),
        SHAPE,
        SampleRate::HZ_8000,
        dsp.tail(Db::new(-120.0)),
    );
}

#[test]
fn a_ring_out_longer_than_the_silence_is_never_reported_as_idle() {
    let (node, controls) = Spring::<f64>::new(
        ChannelMap::MONO,
        SpringLayout::DEFAULT.with_max_decay(MaxDecay::new(Seconds::new(60.0)).unwrap()),
    );
    controls.decay.store(Seconds::new(60.0));
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &ring_script(1, 3_000),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

#[test]
fn a_spring_never_reports_idle_while_a_control_input_has_sound() {
    for input in 0..5 {
        let (node, _) = spring::<f64>(0.2, 1.0);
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
fn a_spring_never_reports_idle_while_its_input_has_sound() {
    let (node, _) = spring::<f64>(0.2, 1.0);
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
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(600));
    steps.extend(sound(3));
    steps.extend(silence(600));
    for map in [ChannelMap::STEREO, ChannelMap::MONO] {
        let summary = idle_is_honest(
            || {
                let (node, controls) = Spring::<f32>::new(map, SpringLayout::DEFAULT);
                controls.decay.store(Seconds::new(0.2));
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
            "the spring was skipped in {} blocks",
            summary.skipped
        );
    }
}

#[test]
fn a_decay_written_while_the_spring_is_skipped_is_heard_in_full_from_the_first_call_after_it() {
    // The decay is 0.2 s while the spring rings out and is skipped, 2 s after block 3 400, and an
    // impulse follows: the second echo has the loop gain of the decay of 2 s, not of a ramp from
    // 0.2 s.
    let mut steps = ring_script(1, 3_500);
    steps.push(InputBlock::new(
        BLOCK,
        Source::Impulse(64 * 3_501),
        Source::Silence,
    ));
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        200
    ]);
    let make = || {
        let (node, controls) = spring::<f64>(0.2, 0.0);
        Instance::new(node).with_tweak(move |block| {
            if block == 3_400 {
                controls.decay.store(Seconds::new(2.0));
            }
        })
    };
    let out = played_with_a_write_in_a_skip(make, SHAPE, &steps, 3_400);
    let at = 64 * 3_501 + 2 * (LOOP + CHIRP);
    let gain = 10f64.powf(-3.0 * (LOOP + CHIRP) as f64 / (2.0 * RATE));
    assert_near(out[at], gain, 1e-9, "the second echo of the second impulse");
}

#[test]
fn a_skip_that_is_not_a_whole_number_of_chunks_gives_the_bits_of_running_the_silence() {
    // Blocks of 17 frames put the skipped stretch off the spring's chunks of 32 frames: the chunk
    // count moves on by the frames skipped, and the first sound after it lands where running the
    // silence puts it.
    let sound = |n| vec![InputBlock::new(17, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(17, Source::Silence, Source::Silence); n];
    let mut steps = sound(40);
    steps.extend(silence(2_000));
    // The sound returns with the control inputs moving, so that the ramps of the design run.
    steps.extend(vec![
        InputBlock::new(
            17,
            Source::Noise(0.5),
            Source::Noise(0.5)
        );
        200
    ]);
    steps.extend(silence(2_000));
    let summary = idle_is_honest(
        || {
            let (node, controls) = Spring::<f64>::new(ChannelMap::STEREO, SpringLayout::DEFAULT);
            controls.decay.store(Seconds::new(0.2));
            Instance::new(node)
        },
        SHAPE,
        config_at(SampleRate::HZ_8000),
        &steps,
    )
    .unwrap();
    assert!(
        summary.skipped > 700,
        "the spring was skipped in {} blocks",
        summary.skipped
    );
}

/// A stereo spring at 8 kHz of a decay of 2 s and no tone filter, as the node and as the dsp's own
/// runner: in `f32` the runner is at rest before its proven tail to 120 dB has run.
fn quick_spring() -> (Spring<f32>, SpringControls, SpringReverb<f32>) {
    let (node, controls) = Spring::<f32>::new(ChannelMap::STEREO, SpringLayout::DEFAULT);
    controls.decay.store(Seconds::new(2.0));
    controls.tone.store(Hz::new(20_000.0));
    let mut bare = SpringReverb::<f32>::new(
        &SpringLayout::DEFAULT.with_width(ChannelCount::STEREO),
        SampleRate::HZ_8000,
    )
    .unwrap();
    bare.retarget_clamped(&DspControls {
        decay: Some(Seconds::new(2.0)),
        tone: Hz::new(20_000.0),
        dispersion: Mix::WET,
    });
    bare.jump_to_target();
    (node, controls, bare)
}

#[test]
fn a_spring_reports_idle_when_its_runner_is_at_rest_before_the_tail_has_run() {
    // The dsp's tail to 120 dB is longer than the frames its own runner takes to reach exactly 0 in
    // `f32`, so the tail alone would report later. The node reports in the first call that ends at
    // or after the runner's rest and skips the calls after it.
    let (node, _, mut bare) = quick_spring();
    let Tail::Finite(tail) = bare.tail(Db::new(-120.0)) else {
        panic!("the spring's tail is not finite");
    };
    let rest = frames_to_rest(
        &mut bare,
        ChannelCount::STEREO,
        ChannelCount::STEREO,
        |runner, block| runner.process(block).unwrap(),
        SpringReverb::is_at_rest,
        10_000_000,
    );
    assert!(
        rest + 2 * BLOCK < tail.get(),
        "rest at {rest}, tail {}",
        tail.get()
    );
    let silent = tail.get().div_ceil(BLOCK) + 20;
    let steps = ring_script(1, silent);
    let rendered = render_honouring_idle(
        Instance::new(node),
        SHAPE,
        config_at(SampleRate::HZ_8000),
        &steps,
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
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them_when_the_runner_reports_before_its_tail()
 {
    // The reports come from the runner's exact rest, so the silent calls the node is skipped for
    // are zeros in both passes, and the pre-delay written in the middle of the silence is taken from
    // the first call after the skip.
    let sound = |n| vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); n];
    let silence = |n| vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); n];
    let mut steps = sound(3);
    steps.extend(silence(1_600));
    steps.extend(sound(3));
    steps.extend(silence(1_600));
    let make = || {
        let (node, controls, _) = quick_spring();
        Instance::new(node).with_tweak_at(64 * 1_400, move || {
            controls.pre_delay.store(Seconds::new(0.02));
        })
    };
    let config = config_at(SampleRate::HZ_8000);
    let before = render_honouring_idle(make(), SHAPE, config, &steps[..1_400]);
    assert!(before.skipped > 0, "not skipped before the write");
    let summary = idle_is_honest(make, SHAPE, config, &steps).unwrap();
    assert!(
        summary.skipped > 700,
        "the spring was skipped in {} blocks",
        summary.skipped
    );
}

#[test]
fn a_spring_first_called_mid_stream_counts_its_chunks_from_frame_0() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(spring::<f64>(2.0, 0.5).0),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}
