//! The control inputs: an offset in the control's own unit, added to the cell.

use crate::support::{OWN, bits, blocks, compressor, samples};
use tutti_graph_contract::{InputBlock, Instance, Source};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::rendered_every_block;
use tutti_nodes_dynamics::Key;
use tutti_units::{CompressionRatio, Db};

/// The last sample of the compressor over 48 blocks of a constant 0.5 with `inputs` on its control
/// inputs, `(index, source)` in the order of the ports (threshold, ratio, attack, release,
/// makeup), the rest silent.
fn last_with(inputs: &[(usize, Source)]) -> f64 {
    let mut step = InputBlock::new(480, Source::Constant(0.5), Source::Silence);
    for &(index, source) in inputs {
        step = step.with_control(index, source);
    }
    *samples(compressor::<f64>(Key::Own).0, OWN, &blocks(48, step))
        .last()
        .unwrap()
}

fn assert_near(got: f64, want: f64, what: &str) {
    assert!(
        (got - want).abs() <= 1e-9 * want.abs(),
        "{what}: got {got}, want {want}"
    );
}

/// The output of a constant 0.5 after the cut of `cut_db` dB.
fn cut_output(cut_db: f64) -> f64 {
    0.5 * 10f64.powf(-cut_db / 20.0)
}

#[test]
fn a_threshold_input_of_plus_six_db_is_a_threshold_six_db_higher() {
    // The threshold is -12 dB: the level of -6.02 dB is 5.98 dB over it, cut by 4.48 dB at 4:1.
    let cut = (20.0 * 0.5f64.log10() + 12.0) * 0.75;
    assert_near(
        last_with(&[(0, Source::Constant(6.0))]),
        cut_output(cut),
        "the threshold at -12 dB",
    );
}

#[test]
fn a_ratio_input_of_plus_one_octave_doubles_the_ratio() {
    // 4 and an input of +1 octave is 8:1: the cut is 11.98 dB * 7/8.
    let cut = (20.0 * 0.5f64.log10() + 18.0) * 7.0 / 8.0;
    assert_near(
        last_with(&[(1, Source::Constant(1.0))]),
        cut_output(cut),
        "the ratio at 8",
    );
}

#[test]
fn a_ratio_below_one_reads_as_one_and_cuts_nothing() {
    assert_eq!(last_with(&[(1, Source::Constant(-50.0))]), 0.5);
}

#[test]
fn an_attack_input_of_plus_one_octave_doubles_the_attack_time() {
    // The attack of 1 ms is 48 frames; doubled it is 96, and after 96 frames the cut has covered
    // 1 - 1/e of its way.
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(2, Source::Constant(1.0));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &blocks(1, step));
    let full = (20.0 * 0.5f64.log10() + 18.0) * 0.75;
    let covered = -20.0 * (out[95] / 0.5).log10() / full;
    let want = 1.0 - (-1.0f64).exp();
    assert!(
        (covered - want).abs() < 0.02,
        "covered {covered} of the cut after 96 frames, want {want}"
    );
}

#[test]
fn a_release_input_of_minus_two_octaves_quarters_the_release_time() {
    // The release of 100 ms is 4800 frames; a quarter of it is 1200. A level of 0.5 for 40 blocks,
    // then 0.05, which is under the threshold: the cut of 8.98 dB eases out with the release, and
    // after 1200 frames of it a factor 1/e of the cut is left.
    let loud = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(3, Source::Constant(-2.0));
    let quiet = InputBlock::new(480, Source::Constant(0.05), Source::Silence)
        .with_control(3, Source::Constant(-2.0));
    let mut script = blocks(40, loud);
    script.extend(blocks(3, quiet));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &script);
    let cut = (20.0 * 0.5f64.log10() + 18.0) * 0.75;
    let left = -20.0 * (out[40 * 480 + 1_199] / 0.05).log10();
    assert!(
        (left - cut / std::f64::consts::E).abs() < 0.02,
        "{left} dB of the cut is left after 1200 frames, want {}",
        cut / std::f64::consts::E
    );
}

#[test]
fn a_makeup_input_of_plus_six_db_multiplies_the_gain_by_ten_to_the_six_over_twenty() {
    let plain = last_with(&[]);
    assert_near(
        last_with(&[(4, Source::Constant(6.0))]),
        plain * 10f64.powf(6.0 / 20.0),
        "the makeup at 6 dB",
    );
}

#[test]
fn a_makeup_past_the_largest_reads_as_the_largest() {
    // The dsp processor's largest makeup is 400 dB either way.
    let plain = last_with(&[]);
    assert_near(
        last_with(&[(4, Source::Constant(500.0))]),
        plain * 10f64.powf(400.0 / 20.0),
        "the makeup at 400 dB",
    );
}

#[test]
fn a_cell_outside_the_range_is_clamped_where_the_compressor_reads_it() {
    let (node, controls) = compressor::<f64>(Key::Own);
    controls.makeup.store(Db::new(450.0));
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence);
    let out = samples(node, OWN, &blocks(48, step));
    assert_near(
        *out.last().unwrap(),
        last_with(&[]) * 10f64.powf(400.0 / 20.0),
        "the makeup cell at 450 dB",
    );
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let plain = last_with(&[]);
    for bad in [0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let all: Vec<_> = (0..5).map(|index| (index, Source::Constant(bad))).collect();
        assert_eq!(last_with(&all).to_bits(), plain.to_bits(), "{bad}");
    }
}

#[test]
fn a_threshold_input_is_read_at_every_frame() {
    // The input steps from 0 to +1 at frame 2401, inside a block: the threshold goes from -18 dB to
    // -17 dB at that frame, and the cut eases toward the new figure over the release of 100 ms,
    // 4800 frames.
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(0, Source::Step(2_401));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &blocks(16, step));
    let cut = |threshold: f64| (20.0 * 0.5f64.log10() - threshold) * 0.75;
    assert_near(
        out[2_400],
        cut_output(cut(-18.0)),
        "the frame before the step",
    );
    assert!(
        out[2_401] > out[2_400],
        "the cut eases from the frame the input steps"
    );
    let eased = cut(-17.0) + (cut(-18.0) - cut(-17.0)) * (-0.5f64).exp();
    let got = -20.0 * (out[4_801] / 0.5).log10();
    assert!(
        (got - eased).abs() < 1e-3,
        "2400 frames on the cut is {got} dB, want {eased} dB"
    );
}

#[test]
fn a_ratio_input_is_read_at_the_frames_that_are_multiples_of_16() {
    // A ratio input that steps at 33, 40 or 47 is first read at frame 48, so the three play the
    // same bits; one that steps at 49 is first read at frame 64.
    let play = |at: u64| {
        let step = InputBlock::new(128, Source::Noise(0.5), Source::Silence)
            .with_control(1, Source::Step(at));
        bits(&samples(compressor::<f64>(Key::Own).0, OWN, &[step]))
    };
    assert_eq!(play(33), play(40));
    assert_eq!(play(40), play(47));
    assert_ne!(play(47), play(49));
}

#[test]
fn a_write_to_the_ratio_cell_after_prepare_moves_the_cut_from_the_next_block() {
    let (node, controls) = compressor::<f64>(Key::Own);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.ratio.store(CompressionRatio::new(8.0).unwrap());
        }
    });
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence);
    let out: Vec<f64> =
        rendered_every_block(instance, OWN, RenderConfig::default(), &blocks(48, step))
            .into_iter()
            .flatten()
            .collect();
    let cut = (20.0 * 0.5f64.log10() + 18.0) * 7.0 / 8.0;
    assert_near(*out.last().unwrap(), cut_output(cut), "ratio 8");
}

/// The cut of a constant 0.5 at the compressor's -18 dB and 4:1, in dB.
fn full_cut() -> f64 {
    (20.0 * 0.5f64.log10() + 18.0) * 0.75
}

#[test]
fn a_makeup_input_acts_at_the_frame_it_moves() {
    // The input steps by 1 dB at frame 19 207, inside a stretch of the grid.
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(4, Source::Step(19_207));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &blocks(48, step));
    assert_near(
        out[19_207] / out[19_206],
        10f64.powf(1.0 / 20.0),
        "the frame of the step over the one before",
    );
}

#[test]
fn an_attack_input_acts_at_the_frame_it_moves() {
    // The attack of 1 ms is 48 frames. The input steps by +1 octave at frame 21: from there the
    // pole is that of 96 frames, on what the first 21 frames left of the way.
    let step = InputBlock::new(128, Source::Constant(0.5), Source::Silence)
        .with_control(2, Source::Step(21));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &[step]);
    for n in [20, 21, 95] {
        let fast = ((n + 1) as f64).min(21.0) / 48.0;
        let slow = ((n + 1) as f64 - 21.0).max(0.0) / 96.0;
        let cut = full_cut() * (1.0 - (-fast - slow).exp());
        assert_near(out[n], cut_output(cut), &format!("frame {n}"));
    }
}

#[test]
fn a_release_input_acts_at_the_frame_it_moves() {
    // The loud level lasts 19 200 frames, then 0.05, which is under the threshold: the cut eases
    // with the release of 4800 frames, and from the 101st quiet frame with that of 9600.
    let loud = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(3, Source::Step(19_300));
    let quiet = InputBlock::new(480, Source::Constant(0.05), Source::Silence)
        .with_control(3, Source::Step(19_300));
    let mut script = blocks(40, loud);
    script.extend(blocks(3, quiet));
    let out = samples(compressor::<f64>(Key::Own).0, OWN, &script);
    for m in [99, 100, 1_199] {
        let fast = ((m + 1) as f64).min(100.0) / 4_800.0;
        let slow = ((m + 1) as f64 - 100.0).max(0.0) / 9_600.0;
        let left = full_cut() * (-fast - slow).exp();
        assert_near(
            out[19_200 + m],
            0.05 * 10f64.powf(-left / 20.0),
            &format!("quiet frame {m}"),
        );
    }
}

#[test]
fn a_makeup_cell_written_under_a_wired_input_still_ramps() {
    // The input holds +6 dB and the cell goes from 0 to 6 dB before frame 19 200: the ramp of
    // 5 ms, 240 frames, is half way 120 frames on, and 12 dB of makeup is there when it ends.
    let (node, controls) = compressor::<f64>(Key::Own);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 40 {
            controls.makeup.store(Db::new(6.0));
        }
    });
    let step = InputBlock::new(480, Source::Constant(0.5), Source::Silence)
        .with_control(4, Source::Constant(6.0));
    let out: Vec<f64> =
        rendered_every_block(instance, OWN, RenderConfig::default(), &blocks(41, step))
            .into_iter()
            .flatten()
            .collect();
    let gain = |n: usize| 20.0 * (out[n] / out[19_199]).log10();
    assert!((gain(19_319) - 3.0).abs() < 0.05, "{} dB", gain(19_319));
    assert!((gain(19_439) - 6.0).abs() < 1e-9, "{} dB", gain(19_439));
}
