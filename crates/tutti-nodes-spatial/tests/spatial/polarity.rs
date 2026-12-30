//! The polarity node: the checks every node passes, the exact inversion, the channels it leaves
//! alone, the refusal of a channel the map lacks and idle.

use crate::support::{checks_at_every_block, every_check, idle_script, played, rendered, script};
use tutti_buffers::{ChannelIndex, ChannelMap, Float, SoundSystem};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{ChannelOutOfRange, Polarity};

/// One signal input and no control input.
const SHAPE: Shape = Shape::new(1, 0);

fn channel(index: usize) -> ChannelIndex {
    ChannelIndex::new(index).unwrap()
}

/// A stereo node that inverts the right channel.
fn flip_right<F: Float>() -> Instance<F> {
    Instance::new(Polarity::<F>::new(ChannelMap::STEREO, [channel(1)]).unwrap())
}

#[test]
fn the_polarity_passes_the_checks_at_f32() {
    every_check(flip_right::<f32>, SHAPE);
}

#[test]
fn the_polarity_passes_the_checks_at_f64() {
    every_check(flip_right::<f64>, SHAPE);
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(flip_right::<f32>, SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        flip_right::<f32>,
        flip_right::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

#[test]
fn the_ports_are_the_signal_then_the_output_of_the_same_map() {
    let map = ChannelMap::from(SoundSystem::Surround51);
    let mut node = Polarity::<f32>::all(map);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [map]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [map]);
}

#[test]
fn an_inverted_channel_is_its_input_times_minus_one_exactly_and_the_others_are_copied() {
    let out = played(
        flip_right::<f64>(),
        SHAPE,
        &script(
            1,
            16,
            Source::Levels([0.3, -0.5, 0.0, 0.0]),
            Source::Silence,
        ),
    );
    assert!(out[..16].iter().all(|&x| x.to_bits() == 0.3f64.to_bits()));
    assert!(out[16..].iter().all(|&x| x.to_bits() == 0.5f64.to_bits()));
}

#[test]
fn every_channel_of_a_node_that_inverts_all_is_negated_bit_for_bit() {
    let node = Polarity::<f64>::all(ChannelMap::STEREO);
    let steps = script(2, 32, Source::Noise(0.5), Source::Silence);
    let out = played(Instance::new(node), SHAPE, &steps);
    for (block, planes) in out.chunks(64).enumerate() {
        for (c, plane) in planes.chunks(32).enumerate() {
            for (frame, &x) in plane.iter().enumerate() {
                let input = Source::Noise(0.5).sample_at(0, c, (block * 32 + frame) as u64);
                assert_eq!(
                    x.to_bits(),
                    (-input).to_bits(),
                    "channel {c} block {block} frame {frame}"
                );
            }
        }
    }
}

#[test]
fn a_zero_becomes_a_zero_of_the_other_sign_and_a_nan_stays_a_nan() {
    let zero = played(
        flip_right::<f64>(),
        SHAPE,
        &script(1, 16, Source::Constant(0.0), Source::Silence),
    );
    assert!(zero[..16].iter().all(|&x| x.to_bits() == 0));
    assert!(
        zero[16..]
            .iter()
            .all(|&x| x.to_bits() == (-0.0f64).to_bits())
    );
    let mut steps = script(1, 16, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(1, 16, Source::Constant(0.5), Source::Silence));
    let out = played(flip_right::<f64>(), SHAPE, &steps);
    assert!(out[..32].iter().all(|x| x.is_nan()));
    assert!(out[32..].iter().all(|x| x.is_finite()));
}

#[test]
fn a_channel_the_map_lacks_is_refused_where_the_node_is_built() {
    let error = Polarity::<f32>::new(ChannelMap::STEREO, [channel(0), channel(2)]).unwrap_err();
    assert_eq!(error.channel, channel(2));
    let _: ChannelOutOfRange = error;
    assert!(Polarity::<f32>::new(ChannelMap::STEREO, []).is_ok());
}

#[test]
fn a_channel_of_a_surround_map_is_the_one_inverted() {
    let map = ChannelMap::from(SoundSystem::Surround51);
    let node = Polarity::<f64>::new(map, [channel(2), channel(5)]).unwrap();
    let steps = script(1, 8, Source::Noise(0.5), Source::Silence);
    let out = played(Instance::new(node), SHAPE, &steps);
    for (c, plane) in out.chunks(8).enumerate() {
        for (frame, &x) in plane.iter().enumerate() {
            let input = Source::Noise(0.5).sample_at(0, c, frame as u64);
            let want = if c == 2 || c == 5 { -input } else { input };
            assert_eq!(x.to_bits(), want.to_bits(), "channel {c} frame {frame}");
        }
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let summary = idle_is_honest(
        flip_right::<f32>,
        SHAPE,
        RenderConfig::default(),
        &idle_script(64),
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

#[test]
fn a_polarity_reports_idle_after_the_first_silent_block_and_not_while_the_signal_sounds() {
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(flip_right::<f64>(), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let sounding = script(30, 64, Source::Noise(0.5), Source::Silence);
    let seen = rendered(flip_right::<f64>(), SHAPE, &sounding);
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}
