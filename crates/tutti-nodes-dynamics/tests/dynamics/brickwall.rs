//! The brickwall: the exact clip, the control input at every frame and idle.

use crate::support::{
    BLOCK, amplitude, assert_near, assert_widths_agree, bits, blocks, driven_between_silences,
    driven_is_the_same_at_every_cut, every_check, honest_idle_skips, idle_of, idle_script,
    input_is_the_moved_cell, played, skipping_equals_running,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_dynamics::Brickwall;
use tutti_units::Db;

const SHAPE: Shape = Shape::new(1, 1);

fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = Brickwall::<F>::new(map);
    Instance::new(node).with_tweak(move |block| {
        controls
            .ceiling
            .store(Db::new(-3.0 * (1 + block % 4) as f64));
    })
}

#[test]
fn the_brickwall_passes_the_checks() {
    every_check::<f32>(|| moving(ChannelMap::MONO), SHAPE);
    every_check::<f64>(|| moving(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        1e-6,
    );
}

fn brickwall<F: Float>(ceiling: f64) -> Brickwall<F> {
    let (node, controls) = Brickwall::new(ChannelMap::MONO);
    controls.ceiling.store(Db::new(ceiling));
    node
}

#[test]
fn a_sample_over_the_ceiling_comes_out_at_it_and_one_under_it_is_untouched() {
    // The ceiling of -6 dB is 0.501. A constant 0.75 is clipped to it, a constant -0.75 to minus it
    // and a constant 0.25 passes bit for bit.
    let ceiling = amplitude(-6.0);
    for (input, want) in [
        (0.75, ceiling),
        (-0.75, -ceiling),
        (0.25, 0.25),
        (-0.25, -0.25),
    ] {
        let script = blocks(
            2,
            InputBlock::new(64, Source::Constant(input), Source::Silence),
        );
        let out = played(brickwall::<f64>(-6.0), SHAPE, &script);
        for (frame, &x) in out.iter().enumerate() {
            assert_near(x, want, 1e-15, &format!("{input} at frame {frame}"));
        }
        if input.abs() < ceiling {
            assert!(out.iter().all(|&x| x == input));
        }
    }
}

#[test]
fn no_sample_of_noise_four_times_full_scale_is_over_the_ceiling() {
    let ceiling = amplitude(-6.0);
    let script = blocks(
        20,
        InputBlock::new(480, Source::Noise(4.0), Source::Silence),
    );
    let out = played(brickwall::<f64>(-6.0), SHAPE, &script);
    assert!(out.iter().all(|x| x.abs() <= ceiling * (1.0 + 1e-15)));
    assert!(
        out.iter().any(|x| x.abs() >= ceiling * (1.0 - 1e-15)),
        "some samples are clipped"
    );
}

#[test]
fn a_stereo_brickwall_clips_each_channel_on_its_own() {
    let (node, controls) = Brickwall::<f64>::new(ChannelMap::STEREO);
    controls.ceiling.store(Db::new(-6.0));
    let step = InputBlock::new(64, Source::Constant(0.75), Source::Silence);
    let out = played(node, SHAPE, &[step]);
    assert_eq!(out.len(), 128);
    assert_near(out[0], amplitude(-6.0), 1e-15, "the left channel");
    assert_near(out[64], amplitude(-6.0), 1e-15, "the right channel");
}

#[test]
fn a_ceiling_input_moves_the_ceiling_in_db_at_every_frame() {
    // The ceiling of -6 dB with an input that steps by 1 dB at frame 100, inside the block: the
    // clip is at -5 dB from that frame, and at -6 dB before it.
    let step = InputBlock::new(480, Source::Constant(0.9), Source::Silence)
        .with_control(0, Source::Step(100));
    let out = played(brickwall::<f64>(-6.0), SHAPE, &[step]);
    assert_near(out[99], amplitude(-6.0), 1e-15, "the frame before the step");
    assert_near(out[100], amplitude(-5.0), 1e-15, "the frame of the step");
    assert_near(out[479], amplitude(-5.0), 1e-15, "the end of the block");
}

#[test]
fn a_ceiling_over_the_level_of_the_float_passes_everything() {
    let (node, controls) = Brickwall::<f32>::new(ChannelMap::MONO);
    controls.ceiling.store(Db::new(399.0));
    let step = InputBlock::new(64, Source::Constant(1.0e10), Source::Silence);
    let out = played(node, SHAPE, &[step]);
    assert!(out.iter().all(|&x| x == 1.0e10f32 as f64));
}

#[test]
fn a_non_finite_control_input_moves_nothing() {
    let step = |control| InputBlock::new(64, Source::Constant(0.9), control);
    let want = played(brickwall::<f64>(-6.0), SHAPE, &[step(Source::Silence)]);
    for bad in [0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let got = played(
            brickwall::<f64>(-6.0),
            SHAPE,
            &[step(Source::Constant(bad))],
        );
        assert_eq!(bits(&got), bits(&want), "{bad}");
    }
}

#[test]
fn the_ports_are_the_signal_the_ceiling_input_then_the_output() {
    let (mut node, _) = Brickwall::<f32>::new(ChannelMap::STEREO);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(maps, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

#[test]
fn the_brickwall_reports_idle_at_the_first_silent_block_and_not_while_an_input_has_sound() {
    let sound = |control| InputBlock::new(BLOCK, Source::Noise(0.5), control);
    let silent = |control| InputBlock::new(BLOCK, Source::Silence, control);
    let mut script = vec![sound(Source::Silence); 4];
    script.extend(vec![silent(Source::Silence); 50]);
    let (skipped, reported) = idle_of(brickwall::<f64>(-6.0), SHAPE, &script);
    assert_eq!((skipped, reported), (49, 1));
    let mut script = vec![sound(Source::Silence); 4];
    script.extend(vec![silent(Source::Noise(0.1)); 50]);
    assert_eq!(idle_of(brickwall::<f64>(-6.0), SHAPE, &script), (0, 0));
    let loud = vec![sound(Source::Silence); 50];
    assert_eq!(idle_of(brickwall::<f64>(-6.0), SHAPE, &loud), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || Instance::new(brickwall::<f32>(-6.0)),
        SHAPE,
        &idle_script(1, 20, 0.5),
    );
    assert!(skipped > 40, "{skipped} blocks skipped");
    // A ceiling written before every block wakes the brickwall in every block.
    let skipped = honest_idle_skips(
        || moving::<f32>(ChannelMap::STEREO),
        SHAPE,
        &idle_script(1, 20, 0.5),
    );
    assert_eq!(skipped, 0, "written every block");
}

#[test]
fn a_ceiling_input_is_added_to_the_cell_once() {
    let script = [InputBlock::new(64, Source::Constant(0.9), Source::Silence)];
    input_is_the_moved_cell(
        || Instance::new(brickwall::<f64>(-6.0)),
        Instance::new(brickwall::<f64>(-9.0)),
        SHAPE,
        &script,
        (0, -3.0),
    );
}

#[test]
fn a_driven_brickwall_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    driven_is_the_same_at_every_cut(|| Instance::new(brickwall::<f64>(-12.0)), SHAPE);
}

#[test]
fn a_driven_brickwall_is_skipped_and_gives_the_bits_of_one_that_runs_the_silence() {
    let script = driven_between_silences(SHAPE, 4);
    let make = || Instance::new(brickwall::<f64>(-12.0));
    assert!(skipping_equals_running(make, SHAPE, &script) > 0);
}
