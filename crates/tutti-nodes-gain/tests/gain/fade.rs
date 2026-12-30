//! The fade node: the checks every node passes, the straight line of a fade and the frame it
//! arrives at, a fade begun during a fade, the control input and idle.

use crate::support::{
    assert_near, bits, checks_at_every_block, every_check, idle_script, rendered, samples, script,
};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    InputBlock, Instance, Rendered, Shape, Source, f32_agrees_with_f64, idle_is_honest,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_gain::{Fade, FadeControls};
use tutti_units::{Normalized, Samples};

/// One signal input and the level control input.
const SHAPE: Shape = Shape::new(1, 1);

fn level(x: f64) -> Normalized {
    Normalized::new(x).unwrap()
}

/// A mono fade of `length` frames at `start` and its cell.
fn fade<F: Float>(length: usize, start: f64) -> (Fade<F>, FadeControls) {
    Fade::new(ChannelMap::MONO, Samples::new(length), level(start))
}

/// A fade of 32 frames whose cell moves between 0, a half and 1 before every block, so a check also
/// covers a cell that changes.
fn moving<F: Float>(map: ChannelMap) -> Instance<F> {
    moved_every(map, 1)
}

/// [`moving`] with its level moved once every `every` blocks: a write wakes the node, so one written
/// before every block is never skipped.
fn moved_every<F: Float>(map: ChannelMap, every: usize) -> Instance<F> {
    let (node, controls) = Fade::<F>::new(map, Samples::new(32), level(0.5));
    Instance::new(node).with_tweak(move |block| {
        controls
            .level
            .store(level([0.5, 1.0, 0.0][block / every % 3]));
    })
}

#[test]
fn the_fade_passes_the_checks_at_f32_mono() {
    every_check(|| moving::<f32>(ChannelMap::MONO), SHAPE);
}

#[test]
fn the_fade_passes_the_checks_at_f64_mono() {
    every_check(|| moving::<f64>(ChannelMap::MONO), SHAPE);
}

#[test]
fn the_fade_passes_the_checks_at_f32_stereo() {
    every_check(|| moving::<f32>(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_fade_passes_the_checks_at_f64_stereo() {
    every_check(|| moving::<f64>(ChannelMap::STEREO), SHAPE);
}

#[test]
fn the_fade_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    checks_at_every_block(|| moving::<f32>(ChannelMap::MONO), SHAPE);
}

#[test]
fn the_two_widths_play_the_same_fade() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

#[test]
fn the_ports_are_the_signal_then_the_level_input_then_the_output() {
    let (mut node, _) = Fade::<f32>::new(ChannelMap::STEREO, Samples::new(10), level(1.0));
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// A mono f64 fade of `length` frames from `start_level` whose cell moves to `end_level` before block 1 of
/// blocks of `block` frames of a constant 1.0, heard as one sequence of `blocks` blocks.
fn written_before_block_1(
    length: usize,
    start_level: f64,
    end_level: f64,
    block: usize,
    blocks: usize,
) -> Vec<f64> {
    let (node, controls) = fade::<f64>(length, start_level);
    let instance = Instance::new(node).with_tweak(move |index| {
        if index == 1 {
            controls.level.store(level(end_level));
        }
    });
    samples(
        instance,
        SHAPE,
        &script(blocks, block, Source::Constant(1.0), Source::Silence),
    )
}

#[test]
fn a_fade_in_reaches_its_level_at_exactly_its_length_in_frames() {
    // Written before frame 64, a grid point: the fade starts there.
    for length in [1, 15, 16, 17, 100, 250] {
        let heard = written_before_block_1(length, 0.0, 1.0, 64, 8);
        assert!(
            heard[..64].iter().all(|x| x.to_bits() == 0),
            "length {length}: before the fade"
        );
        for i in 0..length - 1 {
            assert_near(
                heard[64 + i],
                (i + 1) as f64 / length as f64,
                1e-12,
                &format!("length {length}, frame {i} of the fade"),
            );
        }
        assert!(
            heard[64 + length - 1..].iter().all(|&x| x == 1.0),
            "length {length}: not at 1 from frame {} of the fade",
            length - 1,
        );
    }
}

#[test]
fn a_fade_out_reaches_exact_silence_at_exactly_its_length_in_frames() {
    let length = 100;
    let heard = written_before_block_1(length, 1.0, 0.0, 64, 8);
    assert!(heard[..64].iter().all(|&x| x == 1.0));
    for i in 0..length - 1 {
        assert_near(
            heard[64 + i],
            1.0 - (i + 1) as f64 / length as f64,
            1e-12,
            &format!("frame {i} of the fade"),
        );
    }
    assert!(heard[64 + length - 1..].iter().all(|x| x.to_bits() == 0));
}

#[test]
fn a_fade_of_no_frames_reaches_its_level_at_the_first_frame_after_the_write() {
    let heard = written_before_block_1(0, 0.0, 1.0, 64, 3);
    assert!(heard[..64].iter().all(|x| x.to_bits() == 0));
    assert!(heard[64..].iter().all(|&x| x == 1.0));
}

#[test]
fn a_level_written_between_two_grid_points_starts_the_fade_at_the_next_one() {
    // The block starts at frame 40; the next grid point is frame 48.
    let heard = written_before_block_1(32, 0.0, 1.0, 40, 6);
    assert!(heard[..48].iter().all(|x| x.to_bits() == 0));
    assert_near(heard[48], 1.0 / 32.0, 1e-12, "first frame of the fade");
    assert!(heard[48 + 31..].iter().all(|&x| x == 1.0));
}

#[test]
fn a_level_written_during_a_fade_starts_a_new_fade_from_where_the_level_is() {
    // A fade in of 128 frames from frame 64 is at one half at frame 128, when 0 is written; the
    // fade out from there takes 128 frames.
    let (node, controls) = fade::<f64>(128, 0.0);
    let instance = Instance::new(node).with_tweak(move |block| match block {
        1 => controls.level.store(level(1.0)),
        2 => controls.level.store(level(0.0)),
        _ => {}
    });
    let heard = samples(
        instance,
        SHAPE,
        &script(8, 64, Source::Constant(1.0), Source::Silence),
    );
    assert_near(
        heard[127],
        0.5,
        1e-12,
        "the level at frame 127, the end of the first half",
    );
    for i in 0..127 {
        assert_near(
            heard[128 + i],
            0.5 * (1.0 - (i + 1) as f64 / 128.0),
            1e-12,
            &format!("frame {i} of the second fade"),
        );
    }
    assert!(heard[128 + 127..].iter().all(|x| x.to_bits() == 0));
}

#[test]
fn a_control_input_adds_to_the_level_and_the_sum_stays_between_0_and_1() {
    let from_input = |cell: f64, input: f64| {
        let (node, _) = fade::<f64>(32, cell);
        samples(
            Instance::new(node),
            SHAPE,
            &script(4, 64, Source::Constant(1.0), Source::Constant(input)),
        )
    };
    // The first aim, at frame 0, is cell plus input: the fade from the cell to it takes 32 frames.
    let heard = from_input(0.25, 0.5);
    assert_near(heard[0], 0.25 + 0.5 / 32.0, 1e-12, "first frame");
    assert!(heard[31..].iter().all(|&x| x == 0.75));
    assert!(from_input(0.75, 0.5)[31..].iter().all(|&x| x == 1.0));
    assert!(
        from_input(0.25, -0.5)[31..]
            .iter()
            .all(|x| x.to_bits() == 0)
    );
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let play = |control| {
        let (node, _) = fade::<f64>(32, 0.5);
        samples(
            Instance::new(node),
            SHAPE,
            &script(4, 64, Source::Noise(0.5), control),
        )
    };
    let want = bits(&play(Source::Silence));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(bits(&play(Source::Constant(bad))), want, "{bad}");
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let config = RenderConfig::default();
    for block in [64, 100] {
        let summary = idle_is_honest(
            || moved_every::<f32>(ChannelMap::STEREO, 5),
            SHAPE,
            config,
            &idle_script(block),
        )
        .unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
        let summary = idle_is_honest(
            || moved_every::<f64>(ChannelMap::MONO, 5),
            SHAPE,
            config,
            &idle_script(block),
        )
        .unwrap();
        assert!(summary.skipped > 100, "skipped {} blocks", summary.skipped);
    }
}

fn rendered_fade(
    node: Fade<f64>,
    tweak: impl FnMut(usize) + 'static,
    steps: &[InputBlock],
) -> Rendered {
    rendered(Instance::new(node).with_tweak(tweak), SHAPE, steps)
}

#[test]
fn a_fade_does_not_report_idle_before_it_has_arrived() {
    // Blocks of 16 frames; the level is written before block 2 (frame 32) over a silent signal. The
    // fade of 100 frames ends at frame 132 and is seen to have arrived at the end of block 8
    // (frames 128 to 144): blocks 9 to 15 are skipped.
    let (node, controls) = fade::<f64>(100, 0.0);
    let mut steps = script(2, 16, Source::Noise(0.5), Source::Silence);
    steps.extend(script(14, 16, Source::Silence, Source::Silence));
    let seen = rendered_fade(
        node,
        move |block| {
            if block == 2 {
                controls.level.store(level(1.0));
            }
        },
        &steps,
    );
    assert_eq!((seen.reported, seen.skipped), (1, 7));
}

#[test]
fn a_fade_reports_idle_at_once_when_it_is_at_rest_and_never_while_it_has_sound() {
    let (node, _) = fade::<f64>(100, 0.5);
    let mut steps = script(2, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(10, 64, Source::Silence, Source::Silence));
    let seen = rendered_fade(node, |_| {}, &steps);
    assert_eq!((seen.reported, seen.skipped), (1, 9));

    let (node, _) = fade::<f64>(100, 0.5);
    let seen = rendered_fade(
        node,
        |_| {},
        &script(40, 64, Source::Noise(0.5), Source::Silence),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
    let (node, _) = fade::<f64>(100, 0.5);
    let seen = rendered_fade(
        node,
        |_| {},
        &script(40, 64, Source::Silence, Source::Noise(0.1)),
    );
    assert_eq!((seen.reported, seen.skipped), (0, 0));
}

#[test]
fn a_level_written_while_the_node_is_skipped_starts_its_fade_in_the_writes_block() {
    let (node, controls) = fade::<f64>(100, 1.0);
    let loud = InputBlock::new(64, Source::Constant(1.0), Source::Silence);
    let quiet = InputBlock::new(64, Source::Silence, Source::Silence);
    let mut steps = vec![loud; 2];
    steps.extend(vec![quiet; 4]);
    steps.push(loud);
    let seen = rendered_fade(
        node,
        move |block| {
            if block == 5 {
                controls.level.store(level(0.25));
            }
        },
        &steps,
    );
    // Blocks 3 and 4 are skipped, and the write wakes the node for block 5, at frame 320.
    assert_eq!(seen.skipped, 2);
    // The fade of 100 frames goes on in the block of sound: frame 384 is its step 65.
    for (n, &x) in seen.blocks[6].iter().enumerate() {
        let step = (65 + n).min(100);
        assert_near(
            x,
            1.0 - 0.75 * step as f64 / 100.0,
            1e-12,
            &format!("frame {n}"),
        );
    }
}
