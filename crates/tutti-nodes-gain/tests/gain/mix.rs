//! The mix node: the checks every node passes at several widths and numbers of inputs, the exact
//! contribution of each weight, the ramp, the control inputs, the range and idle.

use crate::support::{
    assert_near, bits, checks_at_every_block, every_check, idle_script, rendered, samples, script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    InputBlock, Instance, Rendered, Shape, Source, f32_agrees_with_f64, idle_is_honest,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_gain::{Mix, MixControls};
use tutti_units::Gain;

/// The shape of a mix of `n` inputs: `n` signal inputs and `n` weight control inputs.
const fn shape(n: usize) -> Shape {
    Shape::new(n, n)
}

fn weights(values: &[f64]) -> Vec<Gain> {
    values.iter().map(|&w| Gain::new(w)).collect()
}

/// A mono mix of the weights `values` and its cells.
fn mix<F: Float>(values: &[f64]) -> (Mix<F>, MixControls) {
    Mix::new(ChannelMap::MONO, &weights(values))
}

/// A mix of `n` inputs whose weights move to new values before every block, one of them to a
/// negative weight, so a check also covers cells that change.
fn moving<F: Float>(map: ChannelMap, n: usize) -> Instance<F> {
    moved_every(map, n, 1)
}

/// [`moving`] with its weights moved once every `every` blocks: a write wakes the node, so one
/// written before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, n: usize, every: usize) -> Instance<F> {
    let start: Vec<Gain> = (0..n).map(|i| Gain::new(1.0 / (1 + i) as f64)).collect();
    let (node, controls) = Mix::<F>::new(map, &start);
    Instance::new(node).with_tweak(move |block| {
        for (i, weight) in controls.weights.iter().enumerate() {
            let step = (block / every + i) % 4;
            weight.store(Gain::new(if step == 3 {
                -0.5
            } else {
                0.25 * (1 + step) as f64
            }));
        }
    })
}

#[test]
fn the_mix_passes_the_checks_at_f32_mono() {
    for n in [1, 2, 3] {
        every_check(|| moving::<f32>(ChannelMap::MONO, n), shape(n));
    }
}

#[test]
fn the_mix_passes_the_checks_at_f64_mono() {
    for n in [1, 2, 3] {
        every_check(|| moving::<f64>(ChannelMap::MONO, n), shape(n));
    }
}

#[test]
fn the_mix_passes_the_checks_at_f32_stereo() {
    for n in [1, 2, 3] {
        every_check(|| moving::<f32>(ChannelMap::STEREO, n), shape(n));
    }
}

#[test]
fn the_mix_passes_the_checks_at_f64_stereo() {
    for n in [1, 2, 3] {
        every_check(|| moving::<f64>(ChannelMap::STEREO, n), shape(n));
    }
}

#[test]
fn the_mix_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for n in [2, 3] {
        checks_at_every_block(|| moving::<f32>(ChannelMap::MONO, n), shape(n));
    }
}

#[test]
fn the_two_widths_play_the_same_mix() {
    for n in [2, 3] {
        f32_agrees_with_f64(
            || moving::<f32>(ChannelMap::STEREO, n),
            || moving::<f64>(ChannelMap::STEREO, n),
            shape(n),
            RenderConfig::default(),
            None,
            1e-6,
        )
        .unwrap();
    }
}

#[test]
fn the_ports_are_the_signals_then_a_weight_input_for_each_then_the_output() {
    let (mut node, controls) = Mix::<f32>::new(ChannelMap::STEREO, &weights(&[1.0, 0.5, 0.25]));
    assert_eq!(controls.weights.len(), 3);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    let mut want = vec![ChannelMap::STEREO; 3];
    want.extend([ChannelMap::MONO; 3]);
    assert_eq!(inputs, want);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// Three constants on the three inputs: 1, 10 and 100.
fn decades() -> InputBlock {
    InputBlock::new(64, Source::Silence, Source::Silence)
        .with_signal(0, Source::Constant(1.0))
        .with_signal(1, Source::Constant(10.0))
        .with_signal(2, Source::Constant(100.0))
}

/// The steady output of a mono mix of weights `weights` over the decades.
fn steady_output(weights: &[f64]) -> f64 {
    let (node, _) = mix::<f64>(weights);
    let heard = samples(
        Instance::new(node),
        shape(weights.len()),
        &vec![decades(); 3],
    );
    assert!(
        heard.iter().all(|&x| x == heard[0]),
        "the mix is not steady"
    );
    heard[0]
}

#[test]
fn each_input_adds_itself_times_its_weight() {
    assert_eq!(steady_output(&[0.5, -2.0, 0.25]), 0.5 - 20.0 + 25.0);
    assert_eq!(steady_output(&[1.0, 0.0, 0.0]), 1.0);
    assert_eq!(steady_output(&[0.0, 1.0, 0.0]), 10.0);
    assert_eq!(steady_output(&[0.0, 0.0, 1.0]), 100.0);
    assert_eq!(steady_output(&[1.0, 1.0, 1.0]), 111.0);
    assert_eq!(steady_output(&[-1.0, 0.0, 0.0]), -1.0);
}

#[test]
fn a_weight_of_zero_contributes_nothing_whatever_the_input_holds() {
    let (node, _) = mix::<f64>(&[1.0, 0.0]);
    let step = InputBlock::new(64, Source::Constant(2.0), Source::Silence)
        .with_signal(1, Source::Constant(f64::MAX));
    let heard = samples(Instance::new(node), shape(2), &vec![step; 2]);
    assert!(heard.iter().all(|&x| x == 2.0));
}

#[test]
fn a_stereo_mix_weighs_each_channel_alike() {
    let (node, _) = Mix::<f64>::new(ChannelMap::STEREO, &weights(&[0.5, 0.25]));
    let step = InputBlock::new(64, Source::Noise(0.5), Source::Silence);
    let heard = samples(Instance::new(node), shape(2), &vec![step; 3]);
    for (block, planes) in heard.chunks(128).enumerate() {
        for (channel, plane) in planes.chunks(64).enumerate() {
            for (frame, &x) in plane.iter().enumerate() {
                let at = (block * 64 + frame) as u64;
                let want = 0.5 * Source::Noise(0.5).sample_at(0, channel, at)
                    + 0.25 * Source::Noise(0.5).sample_at(1, channel, at);
                assert_near(
                    x,
                    want,
                    1e-12,
                    &format!("channel {channel} block {block} frame {frame}"),
                );
            }
        }
    }
}

#[test]
fn a_new_weight_is_reached_in_16_frames_in_a_straight_line_and_the_other_weights_stay() {
    // The first weight moves from 1 to 0 before frame 32 (a grid point); the second stays at 0.5.
    let (node, controls) = mix::<f64>(&[1.0, 0.5]);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.weights[0].store(Gain::new(0.0));
        }
    });
    let step = InputBlock::new(32, Source::Constant(1.0), Source::Silence);
    let heard = samples(instance, shape(2), &vec![step; 4]);
    assert!(heard[..32].iter().all(|&x| x == 1.5));
    for i in 0..16 {
        assert_near(
            heard[32 + i],
            0.5 + (1.0 - (i + 1) as f64 / 16.0),
            1e-12,
            &format!("ramp frame {i}"),
        );
    }
    assert!(heard[48..].iter().all(|&x| x == 0.5));
}

#[test]
fn a_control_input_adds_to_its_own_weight_only() {
    // The second weight input reads +0.5: 0.25 becomes 0.75, and the first weight stays 1.
    let (node, _) = mix::<f64>(&[1.0, 0.25]);
    let step = InputBlock::new(64, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Constant(4.0))
        .with_control(1, Source::Constant(0.5));
    let heard = samples(Instance::new(node), shape(2), &vec![step; 3]);
    assert!(heard[64..].iter().all(|&x| x == 1.0 + 4.0 * 0.75));
}

#[test]
fn a_weight_outside_the_range_reads_as_the_nearest_end() {
    let (node, controls) = mix::<f64>(&[0.0]);
    controls.weights[0].store(Gain::new(100.0));
    let step = InputBlock::new(64, Source::Constant(1.0), Source::Silence);
    let heard = samples(Instance::new(node), shape(1), &vec![step; 3]);
    assert!(heard[64..].iter().all(|&x| x == 16.0));

    let (node, controls) = mix::<f64>(&[0.0]);
    controls.weights[0].store(Gain::new(-100.0));
    let heard = samples(Instance::new(node), shape(1), &vec![step; 3]);
    assert!(heard[64..].iter().all(|&x| x == -16.0));
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let play = |control| {
        let (node, _) = mix::<f64>(&[0.5, 0.25]);
        samples(
            Instance::new(node),
            shape(2),
            &script(4, 64, Source::Noise(0.5), control),
        )
    };
    let want = bits(&play(Source::Silence));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(bits(&play(Source::Constant(bad))), want, "{bad}");
    }
}

#[test]
fn a_mix_of_no_inputs_writes_silence() {
    let (node, controls) = mix::<f64>(&[]);
    assert!(controls.weights.is_empty());
    let heard = samples(
        Instance::new(node),
        shape(0),
        &script(3, 64, Source::Silence, Source::Silence),
    );
    assert_eq!(heard.len(), 192);
    assert!(heard.iter().all(|x| x.to_bits() == 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for n in [2, 3] {
        for block in [64, 100] {
            let summary = idle_is_honest(
                || moved_every::<f32>(ChannelMap::STEREO, n, 5),
                shape(n),
                config,
                &idle_script(block),
            )
            .unwrap();
            assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
            let summary = idle_is_honest(
                || moved_every::<f64>(ChannelMap::MONO, n, 5),
                shape(n),
                config,
                &idle_script(block),
            )
            .unwrap();
            assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
        }
    }
}

fn rendered_mix(node: Mix<f64>, n: usize, steps: &[InputBlock]) -> Rendered {
    rendered(Instance::new(node), shape(n), steps)
}

#[test]
fn a_mix_reports_idle_once_every_input_is_silent_and_never_while_one_has_sound() {
    let (node, _) = mix::<f64>(&[0.5, 0.25, 1.0]);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered_mix(node, 3, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));

    for loud in 0..3 {
        let (node, _) = mix::<f64>(&[0.5, 0.25, 1.0]);
        let step = InputBlock::new(64, Source::Silence, Source::Silence)
            .with_signal(loud, Source::Noise(0.5));
        let seen = rendered_mix(node, 3, &vec![step; 40]);
        assert_eq!(
            (seen.reported, seen.skipped),
            (0, 0),
            "sound on input {loud}"
        );
    }
    for loud in 0..3 {
        let (node, _) = mix::<f64>(&[0.5, 0.25, 1.0]);
        let step = InputBlock::new(64, Source::Silence, Source::Silence)
            .with_control(loud, Source::Noise(0.1));
        let seen = rendered_mix(node, 3, &vec![step; 40]);
        assert_eq!(
            (seen.reported, seen.skipped),
            (0, 0),
            "sound on control input {loud}"
        );
    }
}

#[test]
fn a_mix_does_not_report_idle_before_its_weights_have_arrived() {
    // Blocks of 8 frames; the first weight is written before block 2 (frame 16, a grid point) over
    // silent signals. The ramp of 16 frames ends after block 3: blocks 4 to 9 are skipped.
    let (node, controls) = mix::<f64>(&[1.0, 0.5]);
    let mut steps = script(2, 8, Source::Noise(0.5), Source::Silence);
    steps.extend(script(8, 8, Source::Silence, Source::Silence));
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 2 {
            controls.weights[0].store(Gain::new(0.0));
        }
    });
    let seen = rendered(instance, shape(2), &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 6));
}

#[test]
fn a_weight_written_while_the_node_is_skipped_wakes_it_and_is_reached_over_silence() {
    let (node, controls) = mix::<f64>(&[1.0, 1.0]);
    let loud = InputBlock::new(64, Source::Constant(1.0), Source::Silence);
    let quiet = InputBlock::new(64, Source::Silence, Source::Silence);
    let mut steps = vec![loud; 2];
    steps.extend(vec![quiet; 4]);
    steps.push(loud);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 4 {
            controls.weights[1].store(Gain::new(-3.0));
        }
    });
    let seen = rendered(instance, shape(2), &steps);
    // The write wakes the node for block 4, whose 64 frames the ramp of 16 ends in: blocks 3 and 5
    // are skipped.
    assert_eq!(seen.skipped, 2);
    assert!(
        seen.blocks[6].iter().all(|&x| x == -2.0),
        "{:?}",
        &seen.blocks[6][..4]
    );
}
