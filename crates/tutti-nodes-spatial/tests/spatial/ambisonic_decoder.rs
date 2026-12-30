//! The ambisonic decoder node: the checks every node passes, the sampling decoder's gains on the
//! vertices of a cube, the scalings, the refusals and idle.

use crate::support::{
    assert_near, channel, checks_at_every_block, every_check, idle_script, played, rendered, script,
};
use tutti_buffers::{
    AmbisonicFormat, AmbisonicNormalization, AmbisonicOrder, AmbisonicOrdering, ChannelCount,
    ChannelMap, Float,
};
use tutti_dsp_spatial::SpeakerLayout;
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::{AmbisonicDecoder, DecoderError, Decoding};
use tutti_units::{Azimuth, Direction, Elevation};

/// One signal input and no control input.
const SHAPE: Shape = Shape::new(1, 0);

fn order(order: u8) -> AmbisonicOrder {
    AmbisonicOrder::new(order).unwrap()
}

fn direction(azimuth: f64, elevation: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth), Elevation::new(elevation).unwrap())
}

/// The eight vertices of a cube, the first at 45 degrees and 35.26 degrees up.
fn cube() -> SpeakerLayout {
    let up = (1.0f64 / 3.0f64.sqrt()).asin().to_degrees();
    let ring = [45.0, 135.0, -135.0, -45.0];
    let directions: Vec<Direction> = [up, -up]
        .into_iter()
        .flat_map(|elevation| ring.map(|azimuth| direction(azimuth, elevation)))
        .collect();
    SpeakerLayout::new(&directions).unwrap()
}

/// Speakers at 45, 135, -135 and -45 degrees.
fn quad() -> SpeakerLayout {
    SpeakerLayout::new(&[
        direction(45.0, 0.0),
        direction(135.0, 0.0),
        direction(-135.0, 0.0),
        direction(-45.0, 0.0),
    ])
    .unwrap()
}

fn speakers(count: usize) -> ChannelMap {
    ChannelMap::Discrete(ChannelCount::clamped(count))
}

fn first_order() -> AmbisonicFormat {
    AmbisonicFormat::ambix(order(1))
}

fn decoder<F: Float>(
    layout: &SpeakerLayout,
    format: AmbisonicFormat,
    decoding: Decoding,
) -> AmbisonicDecoder<F> {
    AmbisonicDecoder::new(format, layout, speakers(layout.len()), decoding).unwrap()
}

fn node<F: Float>(decoding: Decoding) -> Instance<F> {
    Instance::new(decoder::<F>(&quad(), first_order(), decoding))
}

#[test]
fn the_decoder_passes_the_checks_at_f32() {
    for decoding in [Decoding::Sampling, Decoding::Allrad] {
        every_check(|| node::<f32>(decoding), SHAPE);
    }
}

#[test]
fn the_decoder_passes_the_checks_at_f64() {
    for decoding in [Decoding::Sampling, Decoding::Allrad] {
        every_check(|| node::<f64>(decoding), SHAPE);
    }
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(|| node::<f32>(Decoding::Allrad), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    for decoding in [Decoding::Sampling, Decoding::Allrad] {
        f32_agrees_with_f64(
            || node::<f32>(decoding),
            || node::<f64>(decoding),
            SHAPE,
            RenderConfig::default(),
            None,
            1e-6,
        )
        .unwrap();
    }
}

#[test]
fn the_ports_are_the_field_then_one_output_of_the_speaker_map() {
    let mut node = decoder::<f32>(&quad(), first_order(), Decoding::Sampling);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::Ambisonic(first_order())]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [speakers(4)]);
}

/// The feed of each speaker of `layout` for the constant field `field`.
fn feeds(
    layout: &SpeakerLayout,
    format: AmbisonicFormat,
    decoding: Decoding,
    field: [f64; 4],
) -> Vec<f64> {
    let width = layout.len();
    let out = played(
        Instance::new(decoder::<f64>(layout, format, decoding)),
        SHAPE,
        &script(1, 16, Source::Levels(field), Source::Silence),
    );
    (0..width).map(|c| channel(&out, 16, width, c)[5]).collect()
}

/// The unit vector of a direction.
fn vector(direction: Direction) -> [f64; 3] {
    let (azimuth, elevation) = (
        direction.azimuth.get().to_radians(),
        direction.elevation.get().to_radians(),
    );
    [
        elevation.cos() * azimuth.cos(),
        elevation.cos() * azimuth.sin(),
        elevation.sin(),
    ]
}

#[test]
fn the_sampling_decoder_of_a_cube_gives_one_plus_three_cosine_over_eight() {
    // Gerzon: at first order each speaker takes `(1 + 3 cos g) / 8` of a plane wave, `g` the angle
    // between the source and the speaker; the gains of a cube's vertices sum to 1.
    let layout = cube();
    let source = layout.directions()[0];
    let field = {
        let [x, y, z] = vector(source);
        [1.0, y, z, x]
    };
    let got = feeds(&layout, first_order(), Decoding::Sampling, field);
    let s = vector(source);
    for (c, direction) in layout.directions().iter().enumerate() {
        let v = vector(*direction);
        let cosine = s[0] * v[0] + s[1] * v[1] + s[2] * v[2];
        assert_near(
            got[c],
            (1.0 + 3.0 * cosine) / 8.0,
            1e-12,
            &format!("speaker {c}"),
        );
    }
    assert_near(got.iter().sum(), 1.0, 1e-12, "the sum of the gains");
    // The speaker the wave comes from is the loudest, at a half, and the opposite one is
    // out of phase at minus a quarter.
    assert_near(got[0], 0.5, 1e-12, "the nearest");
    assert_near(got[6], -0.25, 1e-12, "the opposite");
}

#[test]
fn an_n3d_field_decodes_to_the_same_feeds_as_the_sn3d_field_of_the_same_wave() {
    let layout = cube();
    let source = layout.directions()[3];
    let [x, y, z] = vector(source);
    let sn3d = feeds(&layout, first_order(), Decoding::Sampling, [1.0, y, z, x]);
    let n3d = AmbisonicFormat::new(
        order(1),
        AmbisonicOrdering::Acn,
        AmbisonicNormalization::N3d,
    )
    .unwrap();
    let root = 3.0f64.sqrt();
    let got = feeds(
        &layout,
        n3d,
        Decoding::Sampling,
        [1.0, root * y, root * z, root * x],
    );
    for (a, b) in got.iter().zip(&sn3d) {
        assert_near(*a, *b, 1e-12, "n3d against sn3d");
    }
}

#[test]
fn the_all_round_decoder_of_a_ring_puts_a_source_on_a_speaker_loudest_on_it() {
    let layout = quad();
    for (c, direction) in layout.directions().iter().enumerate() {
        let [x, y, z] = vector(*direction);
        let got = feeds(&layout, first_order(), Decoding::Allrad, [1.0, y, z, x]);
        let loudest = (0..4).max_by(|&a, &b| got[a].total_cmp(&got[b])).unwrap();
        assert_eq!(loudest, c, "{got:?}");
        assert!(got[c] > 0.0);
    }
}

#[test]
fn a_decoder_is_memoryless_a_silent_field_is_silent_feeds() {
    let got = feeds(&quad(), first_order(), Decoding::Allrad, [0.0; 4]);
    assert!(got.iter().all(|&g| g == 0.0));
}

#[test]
fn a_map_of_another_width_than_the_layout_is_refused_where_the_node_is_built() {
    let error = AmbisonicDecoder::<f32>::new(
        first_order(),
        &quad(),
        ChannelMap::STEREO,
        Decoding::Sampling,
    )
    .unwrap_err();
    let DecoderError::Speakers(count) = error else {
        panic!("{error:?}");
    };
    assert_eq!((count.speakers, count.channels.count()), (4, 2));
}

#[test]
fn a_format_that_is_not_acn_with_sn3d_or_n3d_is_refused_where_the_node_is_built() {
    let fuma = AmbisonicFormat::fuma(order(1)).unwrap();
    for decoding in [Decoding::Sampling, Decoding::Allrad] {
        let error = AmbisonicDecoder::<f32>::new(fuma, &quad(), speakers(4), decoding).unwrap_err();
        assert!(matches!(error, DecoderError::Format(_)), "{error:?}");
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let summary = idle_is_honest(
        || node::<f32>(Decoding::Allrad),
        SHAPE,
        RenderConfig::default(),
        &idle_script(64),
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

#[test]
fn a_decoder_reports_idle_after_the_first_silent_block_and_not_while_the_field_sounds() {
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(node::<f64>(Decoding::Sampling), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let sounding = script(30, 64, Source::Noise(0.5), Source::Silence);
    let seen = rendered(node::<f64>(Decoding::Sampling), SHAPE, &sounding);
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}
