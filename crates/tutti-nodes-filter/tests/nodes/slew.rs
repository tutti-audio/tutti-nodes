//! The slew: `1 - exp(-n / (tau rate))` to a steady input, a time to rise and another to fall, the
//! control inputs, idle and the two float widths.

use crate::common::{
    Checks, RATE, assert_near, assert_widths_agree, every_check_at_both_widths, samples,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Shape, Source, change_while_skipped_is_heard,
    first_call_equals_silence_before, idle_is_honest,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{channel, played};
use tutti_nodes_filter::{Slew, SlewControls};
use tutti_units::Seconds;

const SHAPE: Shape = Shape::new(1, 2);

/// A time constant of `frames` frames.
fn frames(frames: f64) -> Seconds {
    Seconds::new(frames / RATE)
}

fn slew<F: Float>(map: ChannelMap, rise: f64, fall: f64) -> (Slew<F>, SlewControls) {
    Slew::new(map, frames(rise), frames(fall))
}

/// The share of the way left after `n` steps of a time constant of `tau` frames.
fn left(n: usize, tau: f64) -> f64 {
    (-(n as f64) / tau).exp()
}

/// 4 blocks of 480 frames of a constant 1, then 4 of silence.
fn up_and_down() -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(480, Source::Constant(1.0), Source::Silence); 4];
    script.extend(vec![
        InputBlock::new(480, Source::Silence, Source::Silence);
        4
    ]);
    script
}

#[test]
fn the_ports_are_the_signal_then_the_rise_and_fall_inputs() {
    let (mut node, _) = slew::<f32>(ChannelMap::STEREO, 10.0, 10.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(
        inputs,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
}

#[test]
fn the_output_rises_at_the_rise_time_and_falls_at_the_fall_time() {
    let out = samples(
        slew::<f64>(ChannelMap::MONO, 100.0, 400.0).0,
        SHAPE,
        &up_and_down(),
    );
    for n in [0, 99, 500, 1_919] {
        assert_near(out[n], 1.0 - left(n + 1, 100.0), 1e-9, "rising");
    }
    let top = out[1_919];
    for n in [0, 99, 399, 1_500] {
        assert_near(out[1_920 + n], top * left(n + 1, 400.0), 1e-9, "falling");
    }
}

#[test]
fn a_time_of_zero_follows_the_signal_at_once() {
    let script = vec![InputBlock::new(64, Source::Noise(0.5), Source::Silence); 4];
    let out = samples(slew::<f64>(ChannelMap::MONO, 0.0, 0.0).0, SHAPE, &script);
    let want: Vec<f64> = (0..256)
        .map(|n| Source::Noise(0.5).sample_at(0, 0, n))
        .collect();
    assert_eq!(out, want);
}

#[test]
fn a_control_input_of_one_octave_doubles_its_own_time() {
    for (port, rise, fall) in [(0, 200.0, 400.0), (1, 100.0, 800.0)] {
        let script: Vec<InputBlock> = up_and_down()
            .into_iter()
            .map(|step| step.with_control(port, Source::Constant(1.0)))
            .collect();
        let out = samples(
            slew::<f64>(ChannelMap::MONO, 100.0, 400.0).0,
            SHAPE,
            &script,
        );
        assert_near(out[199], 1.0 - left(200, rise), 1e-9, "rising");
        assert_near(
            out[1_920 + 199],
            out[1_919] * left(200, fall),
            1e-9,
            "falling",
        );
    }
}

#[test]
fn each_channel_is_smoothed_on_its_own() {
    let levels = Source::Levels([1.0, -0.5, 0.0, 0.0]);
    let step = InputBlock::new(480, levels, Source::Silence);
    let out = samples(
        slew::<f64>(ChannelMap::STEREO, 100.0, 400.0).0,
        SHAPE,
        &[step],
    );
    // The second channel moves away from 0 downward, so it takes the fall time.
    let n = 200;
    assert_near(
        channel(&out, 480, 2, 0)[n],
        1.0 - left(n + 1, 100.0),
        1e-9,
        "up",
    );
    assert_near(
        channel(&out, 480, 2, 1)[n],
        -0.5 * (1.0 - left(n + 1, 400.0)),
        1e-9,
        "down",
    );
}

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = slew::<F>(map, 10.0, 20.0);
    Instance::new(node).with_tweak(move |block| {
        controls.rise.store(frames(1.0 + 7.0 * (block % 5) as f64));
        controls.fall.store(frames(3.0 + 11.0 * (block % 3) as f64));
    })
}

#[test]
fn the_slew_passes_the_checks_at_both_widths_mono_and_stereo() {
    every_check_at_both_widths(SHAPE, Checks::ALL, moving::<f32>, moving::<f64>);
}

#[test]
fn the_slews_two_widths_agree_to_a_few_units_in_the_last_place() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        1e-5,
    );
}

/// Sound, then silence on every input for `silent` blocks of 64, then sound again.
fn burst(silent: usize) -> Vec<InputBlock> {
    let loud = InputBlock::new(64, Source::Noise(0.5), Source::Silence);
    let quiet = InputBlock::new(64, Source::Silence, Source::Silence);
    let mut script = vec![loud; 3];
    script.extend(vec![quiet; silent]);
    script.extend(vec![loud; 3]);
    script
}

#[test]
fn a_slew_reports_idle_once_its_output_is_exactly_zero_and_skipping_changes_no_bit() {
    // A time of 4 frames falls from 0.5 to negligible in about 175 frames at f32.
    let summary = idle_is_honest(
        || Instance::new(slew::<f32>(ChannelMap::STEREO, 4.0, 4.0).0),
        SHAPE,
        RenderConfig::default(),
        &burst(20),
    )
    .unwrap();
    assert!(summary.skipped > 10, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_slew_whose_output_has_not_reached_zero_is_never_skipped() {
    let rendered = render_honouring_idle(
        Instance::new(slew::<f32>(ChannelMap::MONO, 4.0, 48_000.0).0),
        SHAPE,
        RenderConfig::default(),
        &burst(200),
    );
    assert_eq!((rendered.skipped, rendered.reported), (0, 0));
}

/// A fall so long that its step is 0 in `f32`: the output stays where the sound left it, and the
/// node is skipped with its output there.
#[test]
fn a_slew_that_a_step_no_longer_moves_is_skipped_at_its_level() {
    let make = || Instance::new(slew::<f32>(ChannelMap::MONO, 4.0, 1.0e300).0);
    let steps = burst(20);
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &steps).unwrap();
    assert!(summary.skipped >= 18, "{} blocks skipped", summary.skipped);
    let out = played(make(), SHAPE, &steps);
    let rest = out[22 * 64 - 1];
    assert!(rest.abs() > 0.01, "{rest}");
}

#[test]
fn a_fall_written_while_the_slew_rests_at_a_level_wakes_it() {
    change_while_skipped_is_heard(
        || {
            let (node, controls) = slew::<f32>(ChannelMap::MONO, 4.0, 1.0e300);
            let fall = controls.fall;
            (Instance::new(node), move || fall.store(frames(40.0)))
        },
        SHAPE,
        RenderConfig::default(),
        Gap::new(400),
        1e-6,
    )
    .unwrap();
}

#[test]
fn a_rise_written_while_the_slew_is_skipped_is_heard() {
    change_while_skipped_is_heard(
        || {
            let (node, controls) = slew::<f64>(ChannelMap::MONO, 4.0, 4.0);
            let rise = controls.rise;
            (Instance::new(node), move || rise.store(frames(40.0)))
        },
        SHAPE,
        RenderConfig::default(),
        Gap::new(400),
        1e-12,
    )
    .unwrap();
}

#[test]
fn a_slew_first_called_late_takes_its_cells_at_once() {
    first_call_equals_silence_before(
        || {
            let (node, controls) = slew::<f64>(ChannelMap::MONO, 4.0, 4.0);
            Instance::new(node).with_tweak_at(0, move || {
                controls.rise.store(frames(400.0));
                controls.fall.store(frames(400.0));
            })
        },
        SHAPE,
        RenderConfig::default(),
        tutti_units::Frame::new(1_003),
    )
    .unwrap();
}
