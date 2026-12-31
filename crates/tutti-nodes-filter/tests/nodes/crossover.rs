//! The Linkwitz-Riley crossover: each split is a low-pass and a high-pass of order 4, 6.02 dB down
//! at the split (a gain of 0.5), and the bands sum to a flat magnitude.
//!
//! The warped prototype of a split at `fc` is `w = tan(pi f / rate) / tan(pi fc / rate)`; the
//! magnitude of the high-pass of order 4 is `w^4 / (1 + w^4)` and that of the low-pass
//! `1 / (1 + w^4)`.

use crate::common::{
    Checks, RATE, amplitude, assert_near, assert_widths_agree, every_check_at_both_widths,
    idle_reports_are_honest_after,
};
use std::f64::consts::PI;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign, CrossoverSignals};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, first_call_equals_silence_before, idle_is_honest,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::played;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_filter::{Crossover, CrossoverControls};
use tutti_units::{Db, Hz, SampleRate, Samples, Tail};

const BLOCK: usize = 480;

fn shape(splits: usize) -> Shape {
    Shape::new(1, splits)
}

fn hertz(frequencies: &[f64]) -> Vec<Hz> {
    frequencies.iter().map(|&f| Hz::new(f)).collect()
}

fn crossover<F: Float>(map: ChannelMap, splits: &[f64]) -> (Crossover<F>, CrossoverControls) {
    Crossover::new(map, &hertz(splits)).unwrap()
}

fn moving<F: Float>(map: ChannelMap, splits: &[f64]) -> Instance<F> {
    moving_every(map, splits, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(map: ChannelMap, splits: &[f64], blocks: usize) -> Instance<F> {
    let (node, controls) = crossover::<F>(map, splits);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        for (index, split) in controls.splits.iter().enumerate() {
            let base = 200.0 * 4.0_f64.powi(index as i32);
            split.store(Hz::new(base * (1.0 + 0.2 * (block % 5) as f64)));
        }
    })
}

/// The output of every band of the mono `node` over `script` of blocks of `BLOCK` frames: band `b`
/// of block `n` is at `(n * bands + b) * BLOCK`.
fn bands(
    node: impl Node<f64> + 'static,
    splits: usize,
    wires: &[(usize, Source)],
    signal: Source,
    blocks: usize,
) -> Vec<Vec<f64>> {
    let step = wires.iter().fold(
        InputBlock::new(BLOCK, signal, Source::Silence),
        |step, &(index, source)| step.with_control(index, source),
    );
    let out = crate::common::samples(node, shape(splits), &vec![step; blocks]);
    let count = splits + 1;
    (0..count)
        .map(|band| {
            (0..blocks)
                .flat_map(|n| out[(n * count + band) * BLOCK..][..BLOCK].iter().copied())
                .collect()
        })
        .collect()
}

/// The gain of band `band` of the mono crossover `node` at `hz`.
fn gain(node: impl Node<f64> + 'static, splits: usize, band: usize, frequency: f64) -> f64 {
    let cycles = frequency / RATE;
    let out = bands(node, splits, &[], Source::Sine(cycles), 200);
    amplitude(&out[band], cycles, 4_800)
}

fn mono_crossover(splits: &[f64]) -> Crossover<f64> {
    crossover(ChannelMap::MONO, splits).0
}

fn warp(f: f64, split: f64) -> f64 {
    (PI * f / RATE).tan() / (PI * split / RATE).tan()
}

const LAYOUTS: [&[f64]; 3] = [
    &[1_000.0],
    &[300.0, 3_000.0],
    &[100.0, 400.0, 1_600.0, 4_000.0, 9_000.0],
];

#[test]
fn the_ports_are_the_signal_then_a_control_input_for_each_split_and_an_output_for_each_band() {
    for splits in LAYOUTS {
        let (mut node, _) = crossover::<f32>(ChannelMap::STEREO, splits);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
        assert_eq!(inputs.len(), 1 + splits.len());
        assert_eq!(inputs[0], ChannelMap::STEREO);
        assert!(inputs[1..].iter().all(|&map| map == ChannelMap::MONO));
        let outputs: Vec<_> = declaration
            .audio_outputs()
            .iter()
            .map(|(_, m)| *m)
            .collect();
        assert_eq!(outputs, vec![ChannelMap::STEREO; splits.len() + 1]);
    }
}

#[test]
fn no_split_and_more_than_five_are_refused() {
    for count in [0, 6] {
        let frequencies = hertz(&vec![1_000.0; count]);
        assert_eq!(
            Crossover::<f32>::new(ChannelMap::MONO, &frequencies)
                .unwrap_err()
                .splits(),
            count
        );
    }
}

#[test]
fn every_layout_passes_the_checks_at_both_widths_mono_and_stereo() {
    for splits in LAYOUTS {
        every_check_at_both_widths(
            shape(splits.len()),
            Checks::ALL,
            |map| moving::<f32>(map, splits),
            |map| moving::<f64>(map, splits),
        );
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_layout() {
    for splits in LAYOUTS {
        idle_reports_are_honest_after(
            // A move that shortens the tail starts the count again, so the cells move 100 blocks apart,
            // longer than the ring-out.
            || moving_every::<f32>(ChannelMap::STEREO, splits, 100),
            shape(splits.len()),
            512,
            200,
        );
    }
}

#[test]
fn f32_and_f64_agree_for_every_layout() {
    for splits in LAYOUTS {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, splits),
            || moving::<f64>(ChannelMap::STEREO, splits),
            shape(splits.len()),
            1e-4,
        );
    }
}

#[test]
fn both_bands_of_a_split_are_6_db_down_at_the_split() {
    for band in [0, 1] {
        assert_near(
            gain(mono_crossover(&[1_000.0]), 1, band, 1_000.0),
            0.5,
            1e-6,
            &format!("band {band}"),
        );
    }
}

#[test]
fn a_band_has_the_warped_prototype_gain_away_from_the_split() {
    let w = warp(4_000.0, 1_000.0);
    assert_near(
        gain(mono_crossover(&[1_000.0]), 1, 0, 4_000.0),
        1.0 / (1.0 + w.powi(4)),
        1e-6,
        "low band at 4 kHz",
    );
    assert_near(
        gain(mono_crossover(&[1_000.0]), 1, 1, 4_000.0),
        w.powi(4) / (1.0 + w.powi(4)),
        1e-6,
        "high band at 4 kHz",
    );
}

#[test]
fn the_bands_sum_to_a_flat_magnitude() {
    for splits in LAYOUTS {
        for frequency in [50.0, 300.0, 1_000.0, 4_000.0, 10_000.0] {
            let cycles = frequency / RATE;
            let out = bands(
                mono_crossover(splits),
                splits.len(),
                &[],
                Source::Sine(cycles),
                200,
            );
            let sum: Vec<f64> = (0..out[0].len())
                .map(|n| out.iter().map(|band| band[n]).sum())
                .collect();
            assert_near(
                amplitude(&sum, cycles, 4_800),
                1.0,
                1e-6,
                &format!("{} bands at {frequency} Hz", splits.len() + 1),
            );
        }
    }
}

#[test]
fn the_lowest_band_has_gain_one_at_dc_and_the_others_none() {
    let out = bands(
        mono_crossover(&[300.0, 3_000.0]),
        2,
        &[],
        Source::Constant(1.0),
        200,
    );
    let last: Vec<f64> = out.iter().map(|band| *band.last().unwrap()).collect();
    assert_near(last[0], 1.0, 1e-9, "band 0 at DC");
    assert_near(last[1], 0.0, 1e-9, "band 1 at DC");
    assert_near(last[2], 0.0, 1e-9, "band 2 at DC");
}

#[test]
fn the_middle_band_has_the_prototype_gain_of_both_of_its_splits_at_each_of_them() {
    // At the lower split the band is its high-pass, 0.5, times the low-pass of the upper split
    // `1 / (1 + w^4)`; at the upper split it is the low-pass, 0.5, times the high-pass of the lower.
    let low = warp(300.0, 3_000.0).powi(4);
    assert_near(
        gain(mono_crossover(&[300.0, 3_000.0]), 2, 1, 300.0),
        0.5 / (1.0 + low),
        1e-6,
        "at the lower split",
    );
    let high = warp(3_000.0, 300.0).powi(4);
    assert_near(
        gain(mono_crossover(&[300.0, 3_000.0]), 2, 1, 3_000.0),
        0.5 * high / (1.0 + high),
        1e-6,
        "at the upper split",
    );
}

#[test]
fn a_split_control_input_of_one_octave_puts_the_split_at_twice_the_frequency() {
    let cycles = 2_000.0 / RATE;
    let out = bands(
        mono_crossover(&[1_000.0]),
        1,
        &[(0, Source::Constant(1.0))],
        Source::Sine(cycles),
        200,
    );
    assert_near(amplitude(&out[0], cycles, 4_800), 0.5, 1e-6, "low band");
    assert_near(amplitude(&out[1], cycles, 4_800), 0.5, 1e-6, "high band");
}

#[test]
fn a_split_below_the_lowest_reads_as_the_lowest() {
    let (node, _) = crossover::<f64>(ChannelMap::MONO, &[1.0]);
    assert_near(gain(node, 1, 0, 20.0), 0.5, 1e-6, "low band at 20 Hz");
}

#[test]
fn a_split_at_or_below_the_one_before_it_reads_as_one_percent_above_it() {
    // The cells say 1000 Hz and 500 Hz: the second split reads 1010 Hz, where the top band, the
    // high-pass of both splits, is 6 dB down from the second and `w^4 / (1 + w^4)` of the first.
    let w = warp(1_010.0, 1_000.0);
    assert_near(
        gain(mono_crossover(&[1_000.0, 500.0]), 2, 2, 1_010.0),
        0.5 * w.powi(4) / (1.0 + w.powi(4)),
        1e-6,
        "top band at 1010 Hz",
    );
}

#[test]
fn splits_past_the_top_read_just_under_it() {
    // Two splits at 1e9 Hz: the upper reads the top of the range, 0.499 of the rate, and the lower
    // 1 percent under it. The top band is the high-pass of order 4 of both.
    let top = 0.499 * RATE;
    let high = |w: f64| w.powi(4) / (1.0 + w.powi(4));
    assert_near(
        gain(mono_crossover(&[1.0e9, 1.0e9]), 2, 2, 23_900.0),
        high(warp(23_900.0, top / 1.01)) * high(warp(23_900.0, top)),
        1e-6,
        "top band at 23.9 kHz",
    );
}

#[test]
fn the_output_is_the_dsp_crossovers_until_the_ring_out_is_over_and_exact_zero_after_it() {
    use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
    use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign};
    use tutti_units::{SampleRate, Samples};

    const BLOCK: usize = 64;
    let (loud, silent) = (8, 400);
    let (node, _) = crossover::<f64>(ChannelMap::MONO, &[200.0]);
    let mut steps = vec![InputBlock::new(BLOCK, Source::Constant(1.0), Source::Silence); loud];
    steps.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    let rendered = render_honouring_idle(
        Instance::new(node),
        shape(1),
        RenderConfig::default(),
        &steps,
    );
    let (heard, skipped) = (rendered.blocks, rendered.skipped);
    assert!(skipped > 0 && skipped < silent, "{skipped} blocks skipped");

    // The dsp crossover over the same signal is the oracle for what the node leaves out.
    let design = CrossoverDesign::new(&[Hz::new(200.0)], SampleRate::HZ_48000).unwrap();
    let mut bare = Dsp::<f64>::new(
        ChannelCount::MONO,
        design,
        Samples::new(16),
        Samples::new(16),
    )
    .unwrap();
    let mut left_out: f64 = 0.0;
    for (index, node_block) in heard.iter().enumerate() {
        let input = vec![if index < loud { 1.0 } else { 0.0 }; BLOCK];
        let mut want = vec![0.0; 2 * BLOCK];
        let mut block = Block::new(
            Planes::new(&input, ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want, ChannelCount::STEREO).unwrap(),
        )
        .unwrap();
        let zeros = [0.0; BLOCK];
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[..],
        };
        bare.process(CrossoverSignals { splits: [still; 5] }, &mut block)
            .unwrap();
        if index < loud + silent - skipped {
            assert_eq!(
                node_block.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                "block {index} is the dsp crossover's",
            );
        } else {
            assert!(
                node_block.iter().all(|&x| x.to_bits() == 0),
                "block {index} is +0.0"
            );
            left_out = want.iter().fold(left_out, |peak, x| peak.max(x.abs()));
        }
    }
    // What the node left out is below 120 dB under the crossover's peak output of about 1.
    assert!(left_out < 1e-6, "the node left out a ring of {left_out}");
}

#[test]
fn a_split_written_in_the_silence_reports_no_idle_while_the_splits_move() {
    // A split at 20 Hz rings for longer than the 4000 silent frames here. It is written to 200 Hz at
    // frame 1000, taken at the grid point 1008 and reached 16 frames later, at 1024: until then the
    // dsp states no tail, and the block of frames 1020 to 1024, the 256th of the 1001, is the first
    // that states one. The dsp counts it from the last sound, for what the old splits left in the
    // states, and the node counts it from the block after that one.
    use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
    let (node, controls) = crossover::<f64>(ChannelMap::MONO, &[20.0]);
    let instance = Instance::new(node).with_tweak_at(1_000, move || {
        controls.splits[0].store(Hz::new(200.0));
    });
    let mut script = vec![InputBlock::new(4, Source::Constant(0.5), Source::Silence)];
    script.extend(vec![
        InputBlock::new(4, Source::Silence, Source::Silence);
        1_000
    ]);
    let rendered = render_honouring_idle(instance, shape(1), RenderConfig::default(), &script);

    // The dsp crossover over the same frames: what it says once the splits have arrived.
    let design = |split| CrossoverDesign::clamped(Hz::new(split), &[], SampleRate::HZ_48000);
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        design(20.0),
        Samples::new(16),
        Samples::new(16),
    )
    .unwrap();
    let run = |dsp: &mut Dsp<f64>, level: f64| {
        let (input, mut output) = ([level; 4], [0.0; 8]);
        let mut block = Block::new(
            Planes::new(&input, ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut output, ChannelCount::STEREO).unwrap(),
        )
        .unwrap();
        let still = Modulation {
            law: Offset::Linear,
            frames: &[0.0; 4][..],
        };
        dsp.process(CrossoverSignals { splits: [still; 5] }, &mut block)
            .unwrap();
    };
    run(&mut dsp, 0.5);
    for block in 1..256 {
        if block == 1_008 / 4 {
            dsp.retarget(design(200.0)).unwrap();
        }
        run(&mut dsp, 0.0);
    }
    let Tail::Finite(tail) = dsp.tail(Db::new(-120.0)) else {
        panic!("the 200 Hz design's tail is not finite");
    };
    let called = 256 + tail.get().div_ceil(4);
    for _ in 256..called {
        assert!(!dsp.is_at_rest(), "the figure ends the calls");
        run(&mut dsp, 0.0);
    }
    assert_eq!(script.len() - rendered.skipped, called);
}

/// A mono crossover with one split at 1 kHz.
fn one_split_crossover<F: Float>() -> Instance<F> {
    Instance::new(crossover::<F>(ChannelMap::MONO, &[1_000.0]).0)
}

/// The first sample of the low band of [`one_split_crossover`] that `control` on the split's input changes.
fn changes_from(control: Source) -> Option<usize> {
    let low = |control| {
        let out = bands(
            crossover::<f64>(ChannelMap::MONO, &[1_000.0]).0,
            1,
            &[(0, control)],
            Source::Noise(0.5),
            4,
        );
        out[0].iter().map(|y| y.to_bits()).collect::<Vec<_>>()
    };
    low(Source::Silence)
        .iter()
        .zip(&low(control))
        .position(|(a, b)| a != b)
}

#[test]
fn a_split_input_acts_from_the_next_8th_frame() {
    // A step at frame 1009 is read first at frame 1016, the next multiple of the dsp's stride of 8
    // frames and no multiple of the grid's 16, and a pulse of one frame between two strides is never
    // read.
    let at = changes_from(Source::Step(1_009)).expect("the step is heard");
    assert!((1_016..1_024).contains(&at), "the input acts from {at}");
    assert_eq!(changes_from(Source::Impulse(1_009)), None);
}

#[test]
fn a_split_cell_written_on_the_grid_ramps_as_the_dsp_crossover_retargeted_there_does() {
    let (node, controls) = crossover::<f64>(ChannelMap::MONO, &[1_000.0]);
    let node = Instance::new(node).with_tweak_at(1_024, move || {
        controls.splits[0].store(Hz::new(4_000.0));
    });
    let script = [InputBlock::new(512, Source::Noise(0.5), Source::Silence); 4];
    let written = played(node, shape(1), &script);
    let rate = SampleRate::HZ_48000;
    let design = |split| CrossoverDesign::clamped(Hz::new(split), &[], rate);
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        design(1_000.0),
        Samples::new(16),
        Samples::new(16),
    )
    .unwrap();
    let input: Vec<f64> = (0..2_048)
        .map(|n| Source::Noise(0.5).sample_at(0, 0, n))
        .collect();
    let mut output = vec![0.0; 2 * 2_048];
    let zeros = vec![0.0; 2_048];
    for (range, split) in [(0..1_024, 1_000.0), (1_024..2_048, 4_000.0)] {
        dsp.retarget(design(split)).unwrap();
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[range.clone()],
        };
        let mut planes = vec![0.0; 2 * range.len()];
        let mut block = tutti_buffers::Block::new(
            tutti_buffers::Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            tutti_buffers::PlanesMut::new(&mut planes, ChannelCount::STEREO).unwrap(),
        )
        .unwrap();
        dsp.process(CrossoverSignals { splits: [still; 5] }, &mut block)
            .unwrap();
        for band in 0..2 {
            output[band * 2_048..][range.clone()]
                .copy_from_slice(&planes[band * range.len()..][..range.len()]);
        }
    }
    // The node's output is each call's bands in turn.
    let written: Vec<f64> = (0..2)
        .flat_map(|band| {
            (0..4).flat_map(move |call| (call * 2 + band) * 512..(call * 2 + band + 1) * 512)
        })
        .map(|at| written[at])
        .collect();
    assert_eq!(written, output);
}

#[test]
fn zeros_and_non_finite_values_on_the_split_inputs_give_the_bits_of_the_cells() {
    let play = |control| {
        let steps = [InputBlock::new(512, Source::Noise(0.5), control); 8];
        played(
            moving::<f32>(ChannelMap::MONO, LAYOUTS[1]),
            shape(2),
            &steps,
        )
        .iter()
        .map(|y| y.to_bits())
        .collect::<Vec<_>>()
    };
    let want = play(Source::Silence);
    for control in [
        Source::Constant(0.0),
        Source::Constant(f64::NAN),
        Source::Constant(f64::INFINITY),
        Source::Constant(f64::NEG_INFINITY),
    ] {
        assert_eq!(play(control), want, "{control:?}");
    }
}

#[test]
fn driven_splits_give_the_same_bits_at_every_cut() {
    // 17 times 512 frames: each band of each cut, in the order of the frames.
    let play = |block: usize| {
        let steps =
            vec![InputBlock::new(block, Source::Noise(0.5), Source::Noise(0.3)); 8_704 / block];
        let out = played(one_split_crossover::<f32>(), shape(1), &steps);
        (0..2)
            .flat_map(|band| {
                out.chunks(2 * block)
                    .flat_map(move |call| call[band * block..][..block].iter().map(|y| y.to_bits()))
            })
            .collect::<Vec<_>>()
    };
    let whole = play(512);
    for block in [1, 17, 64] {
        assert_eq!(play(block), whole, "blocks of {block} frames");
    }
}

#[test]
fn a_driven_crossover_skipped_over_the_silences_is_honest_in_blocks_of_17_frames() {
    let mut script = vec![InputBlock::new(17, Source::Noise(0.5), Source::Noise(0.3)); 40];
    script.extend(vec![
        InputBlock::new(17, Source::Silence, Source::Silence);
        1_200
    ]);
    script.extend(vec![
        InputBlock::new(
            17,
            Source::Noise(0.5),
            Source::Noise(0.3)
        );
        40
    ]);
    let summary = idle_is_honest(
        one_split_crossover::<f32>,
        shape(1),
        RenderConfig::default(),
        &script,
    )
    .unwrap();
    assert!(summary.skipped > 100, "{} blocks skipped", summary.skipped);
}

#[test]
fn a_crossover_first_called_late_plays_as_one_called_from_the_start() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            one_split_crossover::<f32>,
            shape(1),
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn a_crossover_that_has_heard_only_silence_is_at_rest_and_skipped_after_one_call() {
    let (node, _) = crossover::<f64>(ChannelMap::MONO, &[20.0]);
    let script = vec![InputBlock::new(64, Source::Silence, Source::Silence); 20];
    let rendered = render_honouring_idle(
        Instance::new(node),
        shape(1),
        RenderConfig::default(),
        &script,
    );
    assert_eq!((rendered.reported, rendered.skipped), (1, 19));
}
