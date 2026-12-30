//! The mid/side node: the checks every node passes, the encoding and decoding figures, the round
//! trip and idle.

use crate::support::{
    assert_near, checks_at_every_block, every_check, idle_script, played, rendered, script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{Conversion, MidSide};

/// One signal input and no control input.
const SHAPE: Shape = Shape::new(1, 0);

fn node<F: Float>(conversion: Conversion) -> Instance<F> {
    Instance::new(MidSide::<F>::new(conversion))
}

#[test]
fn the_encoder_and_the_decoder_pass_the_checks_at_f32() {
    for conversion in [Conversion::Encode, Conversion::Decode] {
        every_check(|| node::<f32>(conversion), SHAPE);
    }
}

#[test]
fn the_encoder_and_the_decoder_pass_the_checks_at_f64() {
    for conversion in [Conversion::Encode, Conversion::Decode] {
        every_check(|| node::<f64>(conversion), SHAPE);
    }
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(|| node::<f32>(Conversion::Encode), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    for conversion in [Conversion::Encode, Conversion::Decode] {
        f32_agrees_with_f64(
            || node::<f32>(conversion),
            || node::<f64>(conversion),
            SHAPE,
            RenderConfig::default(),
            None,
            1e-6,
        )
        .unwrap();
    }
}

#[test]
fn the_ports_are_the_stereo_pair_then_the_stereo_pair() {
    let mut node = MidSide::<f32>::new(Conversion::Encode);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::STEREO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// The two output channels of `conversion` for a pair of constants `first` and `second`.
fn output_pair(conversion: Conversion, first: f64, second: f64) -> (f64, f64) {
    let out = played(
        node::<f64>(conversion),
        SHAPE,
        &script(
            1,
            16,
            Source::Levels([first, second, 0.0, 0.0]),
            Source::Silence,
        ),
    );
    assert!(out[..16].iter().all(|&x| x == out[0]));
    assert!(out[16..32].iter().all(|&x| x == out[16]));
    (out[0], out[16])
}

#[test]
fn the_mid_is_the_half_sum_and_the_side_the_half_difference() {
    assert_eq!(output_pair(Conversion::Encode, 0.75, 0.25), (0.5, 0.25));
    assert_eq!(output_pair(Conversion::Encode, 1.0, 1.0), (1.0, 0.0));
    assert_eq!(output_pair(Conversion::Encode, 1.0, -1.0), (0.0, 1.0));
    assert_eq!(output_pair(Conversion::Encode, 0.0, 0.5), (0.25, -0.25));
}

#[test]
fn decoding_adds_and_subtracts_the_side() {
    assert_eq!(output_pair(Conversion::Decode, 0.5, 0.25), (0.75, 0.25));
    assert_eq!(output_pair(Conversion::Decode, 1.0, 0.0), (1.0, 1.0));
    assert_eq!(output_pair(Conversion::Decode, 0.0, 1.0), (1.0, -1.0));
}

#[test]
fn decoding_what_encoding_wrote_gives_the_pair_back_to_the_rounding() {
    for (left, right) in [(0.75, 0.25), (0.3, -0.7), (0.1, 0.2), (-0.9, 0.35)] {
        let (mid, side) = output_pair(Conversion::Encode, left, right);
        let (l, r) = output_pair(Conversion::Decode, mid, side);
        let bound = f64::EPSILON * left.abs().max(right.abs());
        assert_near(l, left, bound, "left");
        assert_near(r, right, bound, "right");
    }
    // A pair whose sum and difference are exact comes back bit for bit.
    let (mid, side) = output_pair(Conversion::Encode, 0.75, 0.25);
    assert_eq!(output_pair(Conversion::Decode, mid, side), (0.75, 0.25));
}

#[test]
fn a_nan_in_the_pair_is_passed_on_and_not_kept() {
    let mut steps = script(1, 16, Source::Constant(f64::NAN), Source::Silence);
    steps.extend(script(2, 16, Source::Constant(0.5), Source::Silence));
    let out = played(node::<f64>(Conversion::Encode), SHAPE, &steps);
    assert!(out[..32].iter().all(|x| x.is_nan()));
    assert!(out[32..].iter().all(|x| x.is_finite()));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for conversion in [Conversion::Encode, Conversion::Decode] {
        let summary =
            idle_is_honest(|| node::<f32>(conversion), SHAPE, config, &idle_script(64)).unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
    }
}

#[test]
fn a_converter_reports_idle_after_the_first_silent_block_and_not_while_the_pair_sounds() {
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(node::<f64>(Conversion::Encode), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let sounding = script(30, 64, Source::Noise(0.5), Source::Silence);
    let seen = rendered(node::<f64>(Conversion::Decode), SHAPE, &sounding);
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}
