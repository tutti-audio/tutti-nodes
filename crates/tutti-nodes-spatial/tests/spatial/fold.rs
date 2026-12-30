//! The fold node: the checks every node passes, the downmix of ITU-R BS.775, the upmix, the
//! conversion of ambisonic formats, the refusals and idle.

use crate::support::{
    assert_near, channel, checks_at_every_block, every_check, idle_script, played, rendered, script,
};
use tutti_buffers::{
    AmbisonicFormat, AmbisonicNormalization, AmbisonicOrder, AmbisonicOrdering, ChannelCount,
    ChannelMap, Float, SoundSystem,
};
use tutti_dsp_spatial::{FoldError, FoldLevels};
use tutti_graph_contract::{Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_spatial::Fold;
use tutti_units::Amplitude;

/// One signal input and no control input.
const SHAPE: Shape = Shape::new(1, 0);

const MINUS_3_DB: f64 = std::f64::consts::FRAC_1_SQRT_2;

fn surround() -> ChannelMap {
    ChannelMap::from(SoundSystem::Surround51)
}

fn node<F: Float>() -> Instance<F> {
    Instance::new(Fold::<F>::new(&surround(), &ChannelMap::STEREO).unwrap())
}

#[test]
fn the_fold_passes_the_checks_at_f32() {
    every_check(node::<f32>, SHAPE);
}

#[test]
fn the_fold_passes_the_checks_at_f64() {
    every_check(node::<f64>, SHAPE);
}

#[test]
fn the_checks_hold_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(node::<f32>, SHAPE);
}

#[test]
fn the_two_widths_play_the_same_stream() {
    f32_agrees_with_f64(
        node::<f32>,
        node::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

#[test]
fn the_ports_are_the_source_map_then_the_destination_map() {
    let mut fold = Fold::<f32>::new(&surround(), &ChannelMap::STEREO).unwrap();
    let (declaration, _) = prepare_alone(&mut fold, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [surround()]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// The output of `fold` over noise of amplitude 0.5 on every input channel: the output channels,
/// each as one stream of 128 frames.
fn over_noise(fold: Fold<f64>, width: usize) -> Vec<Vec<f64>> {
    let out = played(
        Instance::new(fold),
        SHAPE,
        &script(2, 64, Source::Noise(0.5), Source::Silence),
    );
    (0..width).map(|c| channel(&out, 64, width, c)).collect()
}

fn input(c: usize, frame: usize) -> f64 {
    Source::Noise(0.5).sample_at(0, c, frame as u64)
}

/// Panics unless `stream` is `want(frame)` within `bound` at every frame.
fn assert_stream(stream: &[f64], want: impl Fn(usize) -> f64, bound: f64, what: &str) {
    for (frame, &got) in stream.iter().enumerate() {
        assert_near(got, want(frame), bound, &format!("{what}, frame {frame}"));
    }
}

#[test]
fn a_5_1_signal_folds_to_stereo_by_bs_775_at_minus_3_db_and_the_lfe_is_dropped() {
    // Channels of 5.1: L, R, C, LFE, LS, RS. BS.775-2 Annex 4: L' = L + 0.7071 C + 0.7071 LS and
    // R' = R + 0.7071 C + 0.7071 RS.
    let out = over_noise(Fold::new(&surround(), &ChannelMap::STEREO).unwrap(), 2);
    assert_stream(
        &out[0],
        |f| input(0, f) + MINUS_3_DB * input(2, f) + MINUS_3_DB * input(4, f),
        1e-12,
        "left",
    );
    assert_stream(
        &out[1],
        |f| input(1, f) + MINUS_3_DB * input(2, f) + MINUS_3_DB * input(5, f),
        1e-12,
        "right",
    );
}

#[test]
fn only_the_centre_of_a_5_1_signal_is_minus_3_db_on_each_side() {
    let (fold, _) = (
        Fold::<f64>::new(&surround(), &ChannelMap::STEREO).unwrap(),
        (),
    );
    let out = played(
        Instance::new(fold),
        SHAPE,
        &script(1, 16, Source::Levels([0.0, 0.0, 1.0, 0.0]), Source::Silence),
    );
    let (left, right) = (channel(&out, 16, 2, 0), channel(&out, 16, 2, 1));
    assert!(left.iter().all(|&x| (x - MINUS_3_DB).abs() < 1e-15));
    assert!(right.iter().all(|&x| (x - MINUS_3_DB).abs() < 1e-15));
}

#[test]
fn a_level_the_caller_states_replaces_the_standard_and_the_lfe_can_be_sent_to_the_front() {
    let levels = FoldLevels {
        centre: Amplitude::new(0.5).unwrap(),
        surround: Amplitude::new(0.25).unwrap(),
        lfe: Some(Amplitude::new(0.125).unwrap()),
        ..FoldLevels::default()
    };
    let fold = Fold::<f64>::with_levels(&surround(), &ChannelMap::STEREO, levels).unwrap();
    let out = over_noise(fold, 2);
    assert_stream(
        &out[0],
        |f| input(0, f) + 0.5 * input(2, f) + 0.125 * input(3, f) + 0.25 * input(4, f),
        1e-12,
        "left",
    );
    assert_stream(
        &out[1],
        |f| input(1, f) + 0.5 * input(2, f) + 0.125 * input(3, f) + 0.25 * input(5, f),
        1e-12,
        "right",
    );
}

#[test]
fn a_lone_centre_feeds_the_front_pair_at_gain_one_and_a_5_1_destination_leaves_the_rest_silent() {
    let fold = Fold::<f64>::new(&ChannelMap::MONO, &surround()).unwrap();
    let out = over_noise(fold, 6);
    assert_stream(&out[2], |f| input(0, f), 0.0, "the centre");
    for c in [0, 1, 3, 4, 5] {
        assert_stream(&out[c], |_| 0.0, 0.0, &format!("channel {c}"));
    }
    let fold = Fold::<f64>::new(&ChannelMap::MONO, &ChannelMap::STEREO).unwrap();
    let out = over_noise(fold, 2);
    assert_stream(&out[0], |f| input(0, f), 0.0, "left");
    assert_stream(&out[1], |f| input(0, f), 0.0, "right");
}

#[test]
fn a_stereo_pair_folds_to_mono_as_its_average() {
    let fold = Fold::<f64>::new(&ChannelMap::STEREO, &ChannelMap::MONO).unwrap();
    let out = over_noise(fold, 1);
    assert_stream(
        &out[0],
        |f| (input(0, f) + input(1, f)) / 2.0,
        1e-15,
        "mono",
    );
}

#[test]
fn the_same_map_is_copied_bit_for_bit_and_a_speaker_in_both_maps_goes_across_at_one() {
    let fold = Fold::<f64>::new(&surround(), &surround()).unwrap();
    let out = over_noise(fold, 6);
    for (c, stream) in out.iter().enumerate() {
        assert_stream(stream, |f| input(c, f), 0.0, &format!("channel {c}"));
    }
    // 5.1 to quad keeps the surrounds as they are and folds the centre into the front pair.
    let quad = ChannelMap::from(SoundSystem::Quad);
    let fold = Fold::<f64>::new(&surround(), &quad).unwrap();
    let out = over_noise(fold, 4);
    assert_stream(
        &out[0],
        |f| input(0, f) + MINUS_3_DB * input(2, f),
        1e-12,
        "front left",
    );
    assert_stream(&out[2], |f| input(4, f), 0.0, "rear left");
}

#[test]
fn an_ambisonic_format_is_converted_to_another_by_the_scale_of_each_degree() {
    // N3D is SN3D times sqrt(2 n + 1) in degree n.
    let order = AmbisonicOrder::new(2).unwrap();
    let sn3d = ChannelMap::Ambisonic(AmbisonicFormat::ambix(order));
    let n3d = ChannelMap::Ambisonic(
        AmbisonicFormat::new(order, AmbisonicOrdering::Acn, AmbisonicNormalization::N3d).unwrap(),
    );
    let fold = Fold::<f64>::new(&sn3d, &n3d).unwrap();
    let out = over_noise(fold, 9);
    for (c, stream) in out.iter().enumerate() {
        let degree = if c == 0 {
            0
        } else if c < 4 {
            1
        } else {
            2
        };
        let scale = f64::from(2 * degree + 1).sqrt();
        assert_stream(
            stream,
            |f| input(c, f) * scale,
            1e-12,
            &format!("channel {c}"),
        );
    }
}

#[test]
fn speakers_and_a_field_are_not_folded_into_each_other_and_a_channel_without_a_place_is_refused() {
    let field = ChannelMap::Ambisonic(AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap()));
    let error = Fold::<f32>::new(&ChannelMap::from(SoundSystem::Quad), &field).unwrap_err();
    assert_eq!(error, FoldError::AmbisonicMismatch);
    let error = Fold::<f32>::new(&field, &ChannelMap::STEREO).unwrap_err();
    assert_eq!(error, FoldError::AmbisonicMismatch);
    let discrete = ChannelMap::Discrete(ChannelCount::clamped(5));
    let error = Fold::<f32>::new(&discrete, &ChannelMap::STEREO).unwrap_err();
    assert!(matches!(error, FoldError::Unassigned { .. }), "{error:?}");
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let summary = idle_is_honest(
        node::<f32>,
        SHAPE,
        RenderConfig::default(),
        &idle_script(64),
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
}

#[test]
fn a_fold_reports_idle_after_the_first_silent_block_and_not_while_the_signal_sounds() {
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered(node::<f64>(), SHAPE, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));
    let sounding = script(30, 64, Source::Noise(0.5), Source::Silence);
    let seen = rendered(node::<f64>(), SHAPE, &sounding);
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}
