//! The Linkwitz-Riley crossover: each split is a low-pass and a high-pass of order 4, 6.02 dB down
//! at the split (a gain of 0.5), and the bands sum to a flat magnitude.
//!
//! The warped prototype of a split at `fc` is `w = tan(pi f / rate) / tan(pi fc / rate)`; the
//! magnitude of the high-pass of order 4 is `w^4 / (1 + w^4)` and that of the low-pass
//! `1 / (1 + w^4)`.

use crate::common::{
    Checks, RATE, amplitude, every_check_at_both_widths, idle_reports_are_honest_after, near,
    widths_agree,
};
use std::f64::consts::PI;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign, CrossoverSignals};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, Step, render_honouring_idle};
use tutti_nodes_filter::{Crossover, CrossoverControls};
use tutti_units::{Db, Hz, SampleRate, Samples, Tail};

const BLOCK: usize = 480;

fn shape(splits: usize) -> Shape {
    Shape {
        signals: 1,
        controls: splits,
    }
}

fn hz(frequencies: &[f64]) -> Vec<Hz> {
    frequencies.iter().map(|&f| Hz::new(f)).collect()
}

fn crossover<F: Float>(map: ChannelMap, splits: &[f64]) -> (Crossover<F>, CrossoverControls) {
    Crossover::new(map, &hz(splits)).unwrap()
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
        Step::new(BLOCK, signal, Source::Silence),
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

fn mono(splits: &[f64]) -> Crossover<f64> {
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
        let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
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
        let frequencies = hz(&vec![1_000.0; count]);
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
        widths_agree(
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
        near(
            gain(mono(&[1_000.0]), 1, band, 1_000.0),
            0.5,
            1e-6,
            &format!("band {band}"),
        );
    }
}

#[test]
fn a_band_has_the_warped_prototype_gain_away_from_the_split() {
    let w = warp(4_000.0, 1_000.0);
    near(
        gain(mono(&[1_000.0]), 1, 0, 4_000.0),
        1.0 / (1.0 + w.powi(4)),
        1e-6,
        "low band at 4 kHz",
    );
    near(
        gain(mono(&[1_000.0]), 1, 1, 4_000.0),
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
            let out = bands(mono(splits), splits.len(), &[], Source::Sine(cycles), 200);
            let sum: Vec<f64> = (0..out[0].len())
                .map(|n| out.iter().map(|band| band[n]).sum())
                .collect();
            near(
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
    let out = bands(mono(&[300.0, 3_000.0]), 2, &[], Source::Constant(1.0), 200);
    let last: Vec<f64> = out.iter().map(|band| *band.last().unwrap()).collect();
    near(last[0], 1.0, 1e-9, "band 0 at DC");
    near(last[1], 0.0, 1e-9, "band 1 at DC");
    near(last[2], 0.0, 1e-9, "band 2 at DC");
}

#[test]
fn the_middle_band_has_the_prototype_gain_of_both_of_its_splits_at_each_of_them() {
    // At the lower split the band is its high-pass, 0.5, times the low-pass of the upper split
    // `1 / (1 + w^4)`; at the upper split it is the low-pass, 0.5, times the high-pass of the lower.
    let low = warp(300.0, 3_000.0).powi(4);
    near(
        gain(mono(&[300.0, 3_000.0]), 2, 1, 300.0),
        0.5 / (1.0 + low),
        1e-6,
        "at the lower split",
    );
    let high = warp(3_000.0, 300.0).powi(4);
    near(
        gain(mono(&[300.0, 3_000.0]), 2, 1, 3_000.0),
        0.5 * high / (1.0 + high),
        1e-6,
        "at the upper split",
    );
}

#[test]
fn a_split_control_input_of_one_octave_puts_the_split_at_twice_the_frequency() {
    let cycles = 2_000.0 / RATE;
    let out = bands(
        mono(&[1_000.0]),
        1,
        &[(0, Source::Constant(1.0))],
        Source::Sine(cycles),
        200,
    );
    near(amplitude(&out[0], cycles, 4_800), 0.5, 1e-6, "low band");
    near(amplitude(&out[1], cycles, 4_800), 0.5, 1e-6, "high band");
}

#[test]
fn a_split_below_the_lowest_reads_as_the_lowest() {
    let (node, _) = crossover::<f64>(ChannelMap::MONO, &[1.0]);
    near(gain(node, 1, 0, 20.0), 0.5, 1e-6, "low band at 20 Hz");
}

#[test]
fn a_split_at_or_below_the_one_before_it_reads_as_one_percent_above_it() {
    // The cells say 1000 Hz and 500 Hz: the second split reads 1010 Hz, where the top band, the
    // high-pass of both splits, is 6 dB down from the second and `w^4 / (1 + w^4)` of the first.
    let w = warp(1_010.0, 1_000.0);
    near(
        gain(mono(&[1_000.0, 500.0]), 2, 2, 1_010.0),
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
    near(
        gain(mono(&[1.0e9, 1.0e9]), 2, 2, 23_900.0),
        high(warp(23_900.0, top / 1.01)) * high(warp(23_900.0, top)),
        1e-6,
        "top band at 23.9 kHz",
    );
}

#[test]
fn the_output_is_the_dsp_crossovers_until_the_ring_out_is_over_and_exact_zero_after_it() {
    use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
    use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign};
    use tutti_nodes_contract::render_honouring_idle;
    use tutti_units::{SampleRate, Samples};

    const BLOCK: usize = 64;
    let (loud, silent) = (8, 400);
    let (node, _) = crossover::<f64>(ChannelMap::MONO, &[200.0]);
    let mut steps = vec![Step::new(BLOCK, Source::Constant(1.0), Source::Silence); loud];
    steps.extend(vec![
        Step::new(BLOCK, Source::Silence, Source::Silence);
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
    // A split at 20 Hz rings for longer than the 2000 silent frames here. It is written to 5 kHz at
    // frame 1000, taken at the grid point 1008 and reached 16 frames later, at 1024: until then the
    // dsp states no tail, and the block of frames 1020 to 1024, the 256th of the 501, is the first
    // that states the 5 kHz design's. That figure is shorter, so its count starts at the block
    // after it.
    let (node, controls) = crossover::<f64>(ChannelMap::MONO, &[20.0]);
    let instance = Instance::new(node).with_tweak_at(1_000, move || {
        controls.splits[0].store(Hz::new(5_000.0));
    });
    let mut script = vec![Step::new(4, Source::Noise(0.5), Source::Silence)];
    script.extend(vec![Step::new(4, Source::Silence, Source::Silence); 500]);
    let rendered = render_honouring_idle(instance, shape(1), RenderConfig::default(), &script);
    let design = CrossoverDesign::clamped(Hz::new(5_000.0), &[], SampleRate::HZ_48000);
    let dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        design,
        Samples::new(16),
        Samples::new(16),
    )
    .unwrap();
    let Tail::Finite(tail) = dsp.tail(Db::new(-120.0)) else {
        panic!("the 5 kHz design's tail is not finite");
    };
    assert_eq!(
        script.len() - rendered.skipped,
        256 + tail.get().div_ceil(4)
    );
}
