//! The cut filters: the gain of each family at its stated point, the cutoff and the order.
//!
//! The cutoff of a Butterworth filter is 3.01 dB down, of a Linkwitz-Riley filter 6.02 dB down, of
//! a Chebyshev I or an elliptic filter its ripple down (the passband edge) and of a Chebyshev II
//! filter its attenuation down (the stopband edge).

use crate::common::{
    Checks, RATE, amplitude, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths,
    gain_at, idle_reports_are_honest_after, samples,
};
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_section::SeriesFilter;
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_filter::{
    Cut, CutAlignment, CutControls, CutDesign, EllipticTolerances, FilterType, LinkwitzRileyOrder,
    Order, PassbandRipple, StopbandAttenuation,
};
use tutti_units::{Db, Hz, SampleRate, Samples, Tail};

const SHAPE: Shape = Shape::new(1, 1);

fn order(n: u8) -> Order {
    Order::new(n).unwrap()
}

fn linkwitz_riley(n: u8) -> CutAlignment {
    CutAlignment::LinkwitzRiley(LinkwitzRileyOrder::new(n).unwrap())
}

fn chebyshev_one(db: f64) -> CutAlignment {
    CutAlignment::ChebyshevI {
        order: order(4),
        ripple: PassbandRipple::new(Db::new(db)).unwrap(),
    }
}

fn chebyshev_two(db: f64) -> CutAlignment {
    CutAlignment::ChebyshevII {
        order: order(4),
        attenuation: StopbandAttenuation::new(Db::new(db)).unwrap(),
    }
}

fn tolerances(ripple: f64, attenuation: f64) -> EllipticTolerances {
    EllipticTolerances::new(
        PassbandRipple::new(Db::new(ripple)).unwrap(),
        StopbandAttenuation::new(Db::new(attenuation)).unwrap(),
    )
    .unwrap()
}

fn elliptic(ripple: f64, attenuation: f64) -> CutAlignment {
    CutAlignment::Elliptic {
        order: order(5),
        tolerances: tolerances(ripple, attenuation),
    }
}

fn cut<F: Float>(
    map: ChannelMap,
    filter_type: FilterType,
    alignment: CutAlignment,
    cutoff: f64,
) -> (Cut<F>, CutControls) {
    Cut::new(
        map,
        CutDesign::new(filter_type, alignment).unwrap(),
        Hz::new(cutoff),
    )
}

fn mono_cut(filter_type: FilterType, alignment: CutAlignment) -> Cut<f64> {
    cut(ChannelMap::MONO, filter_type, alignment, 1_000.0).0
}

fn moving<F: Float>(
    map: ChannelMap,
    filter_type: FilterType,
    alignment: CutAlignment,
) -> Instance<F> {
    moving_every(map, filter_type, alignment, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(
    map: ChannelMap,
    filter_type: FilterType,
    alignment: CutAlignment,
    blocks: usize,
) -> Instance<F> {
    let (node, controls) = cut::<F>(map, filter_type, alignment, 1_000.0);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        controls
            .cutoff
            .store(Hz::new(500.0 + 250.0 * (block % 7) as f64));
    })
}

fn alignments() -> [CutAlignment; 5] {
    [
        CutAlignment::Butterworth(order(5)),
        linkwitz_riley(4),
        chebyshev_one(1.0),
        chebyshev_two(40.0),
        elliptic(0.5, 60.0),
    ]
}

const TYPES: [FilterType; 2] = [FilterType::LowPass, FilterType::HighPass];

#[test]
fn the_ports_are_the_signal_then_the_cutoff_input() {
    let (mut node, _) = cut::<f32>(
        ChannelMap::STEREO,
        FilterType::LowPass,
        CutAlignment::Butterworth(order(4)),
        1_000.0,
    );
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(inputs, [ChannelMap::STEREO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert_eq!(SHAPE.signals + SHAPE.controls, inputs.len());
}

#[test]
fn every_family_passes_the_checks_at_both_widths_mono_and_stereo() {
    for ty in TYPES {
        for alignment in alignments() {
            every_check_at_both_widths(
                SHAPE,
                Checks::ALL,
                |map| moving::<f32>(map, ty, alignment),
                |map| moving::<f64>(map, ty, alignment),
            );
        }
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_family() {
    for alignment in alignments() {
        // A move that shortens the tail starts the count again, so the cells move 100 blocks apart,
        // longer than the ring-out.
        idle_reports_are_honest_after(
            || moving_every::<f32>(ChannelMap::STEREO, FilterType::LowPass, alignment, 100),
            SHAPE,
            64,
            200,
        );
    }
}

#[test]
fn f32_and_f64_agree_to_the_bound_for_every_family() {
    for alignment in alignments() {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, FilterType::LowPass, alignment),
            || moving::<f64>(ChannelMap::STEREO, FilterType::LowPass, alignment),
            SHAPE,
            1e-4,
        );
    }
}

#[test]
fn a_butterworth_filter_of_every_order_is_3_db_down_at_the_cutoff() {
    for n in [1, 2, 3, 4, 8, 16] {
        for ty in TYPES {
            assert_near(
                gain_at(
                    mono_cut(ty, CutAlignment::Butterworth(order(n))),
                    SHAPE,
                    1_000.0,
                    &[],
                ),
                FRAC_1_SQRT_2,
                1e-6,
                &format!("{ty:?} of order {n}"),
            );
        }
    }
}

#[test]
fn a_butterworth_low_pass_has_the_warped_prototype_gain_two_octaves_above_the_cutoff() {
    // The prototype `1 / sqrt(1 + w^(2 n))` at the analog frequency `w` the bilinear map gives.
    let warp = (PI * 4_000.0 / RATE).tan() / (PI * 1_000.0 / RATE).tan();
    assert_near(
        gain_at(
            mono_cut(FilterType::LowPass, CutAlignment::Butterworth(order(4))),
            SHAPE,
            4_000.0,
            &[],
        ),
        1.0 / (1.0 + warp.powi(8)).sqrt(),
        1e-6,
        "gain at 4 kHz",
    );
}

#[test]
fn a_low_pass_has_gain_one_at_dc_and_a_high_pass_none() {
    assert_near(
        at_rest(
            mono_cut(FilterType::LowPass, CutAlignment::Butterworth(order(4))),
            SHAPE,
        ),
        1.0,
        1e-9,
        "low-pass at DC",
    );
    assert_near(
        at_rest(
            mono_cut(FilterType::HighPass, CutAlignment::Butterworth(order(4))),
            SHAPE,
        ),
        0.0,
        1e-9,
        "high-pass at DC",
    );
}

#[test]
fn a_linkwitz_riley_filter_is_6_db_down_at_the_cutoff() {
    for n in [2, 4, 8] {
        for ty in TYPES {
            assert_near(
                gain_at(mono_cut(ty, linkwitz_riley(n)), SHAPE, 1_000.0, &[]),
                0.5,
                1e-6,
                &format!("{ty:?} of order {n}"),
            );
        }
    }
}

#[test]
fn a_linkwitz_riley_low_pass_and_high_pass_sum_to_a_flat_magnitude() {
    // An even Butterworth half (order 4 and 8): the two are in phase, so the sum is an all-pass.
    for n in [4, 8] {
        for hz in [100.0, 1_000.0, 5_000.0] {
            let cycles = hz / RATE;
            let script = vec![InputBlock::new(480, Source::Sine(cycles), Source::Silence); 48];
            let low = samples(
                mono_cut(FilterType::LowPass, linkwitz_riley(n)),
                SHAPE,
                &script,
            );
            let high = samples(
                mono_cut(FilterType::HighPass, linkwitz_riley(n)),
                SHAPE,
                &script,
            );
            let sum: Vec<f64> = low.iter().zip(&high).map(|(a, b)| a + b).collect();
            assert_near(
                amplitude(&sum, cycles, 4_800),
                1.0,
                1e-6,
                &format!("order {n} at {hz} Hz"),
            );
        }
    }
}

#[test]
fn a_chebyshev_one_filter_is_its_ripple_down_at_the_cutoff() {
    for db in [0.5, 1.0, 3.0] {
        for ty in TYPES {
            assert_near(
                gain_at(mono_cut(ty, chebyshev_one(db)), SHAPE, 1_000.0, &[]),
                Db::new(-db).to_amplitude().get(),
                1e-6,
                &format!("{ty:?} with {db} dB of ripple"),
            );
        }
    }
}

#[test]
fn a_chebyshev_two_filter_is_its_attenuation_down_at_the_cutoff() {
    for db in [30.0, 40.0] {
        for ty in TYPES {
            assert_near(
                gain_at(mono_cut(ty, chebyshev_two(db)), SHAPE, 1_000.0, &[]),
                Db::new(-db).to_amplitude().get(),
                1e-6,
                &format!("{ty:?} with {db} dB of attenuation"),
            );
        }
    }
}

#[test]
fn an_elliptic_filter_is_its_ripple_down_at_the_passband_edge() {
    for ty in TYPES {
        assert_near(
            gain_at(mono_cut(ty, elliptic(0.5, 60.0)), SHAPE, 1_000.0, &[]),
            Db::new(-0.5).to_amplitude().get(),
            1e-6,
            &format!("{ty:?}"),
        );
    }
}

#[test]
fn a_cutoff_control_input_of_one_octave_puts_the_gain_at_twice_the_cutoff() {
    assert_near(
        gain_at(
            mono_cut(FilterType::LowPass, CutAlignment::Butterworth(order(4))),
            SHAPE,
            2_000.0,
            &[(0, Source::Constant(1.0))],
        ),
        FRAC_1_SQRT_2,
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_cutoff_below_the_lowest_reads_as_the_lowest() {
    let (node, _) = cut::<f64>(
        ChannelMap::MONO,
        FilterType::LowPass,
        CutAlignment::Butterworth(order(2)),
        1.0,
    );
    assert_near(
        gain_at(node, SHAPE, 20.0, &[]),
        FRAC_1_SQRT_2,
        1e-6,
        "gain at the lowest cutoff",
    );
}

#[test]
fn a_cutoff_above_the_highest_reads_as_the_highest_not_as_the_last_design_that_worked() {
    // The highest cutoff is 0.499 of the rate: the prototype `1 / sqrt(1 + w^4)` at the analog
    // frequency `w` that the bilinear map gives 10 kHz then.
    let (node, _) = cut::<f64>(
        ChannelMap::MONO,
        FilterType::LowPass,
        CutAlignment::Butterworth(order(2)),
        1.0e9,
    );
    let warp = (PI * 10_000.0 / RATE).tan() / (PI * 0.499).tan();
    assert_near(
        gain_at(node, SHAPE, 10_000.0, &[]),
        1.0 / (1.0 + warp.powi(4)).sqrt(),
        1e-6,
        "gain at 10 kHz",
    );
}

#[test]
fn a_cutoff_written_in_the_silence_reports_no_idle_while_the_filter_ramps() {
    // A low-pass at 20 Hz rings for longer than the 4000 silent frames here. The cutoff is written
    // to 200 Hz at frame 1000, taken at the grid point 1008 and reached 16 frames later, at 1024:
    // until then the dsp states no tail, and the block of frames 1020 to 1024, the 256th of the
    // 1001, is the first that states one. The dsp counts it from the last sound, for what the 20 Hz
    // design left in the states, and the node counts it from the block after that one. The figure
    // is over before the states of the 200 Hz design are exactly 0, so it is what ends the calls.
    let series = |cutoff| {
        CutDesign::new(FilterType::LowPass, linkwitz_riley(2))
            .unwrap()
            .design_clamped(Hz::new(cutoff), SampleRate::HZ_48000)
            .to_svf::<f64>()
    };
    let called = |write: bool| {
        let (node, controls) = cut::<f64>(
            ChannelMap::MONO,
            FilterType::LowPass,
            linkwitz_riley(2),
            20.0,
        );
        let instance = Instance::new(node).with_tweak_at(1_000, move || {
            if write {
                controls.cutoff.store(Hz::new(200.0));
            }
        });
        let mut script = vec![InputBlock::new(4, Source::Constant(0.5), Source::Silence)];
        script.extend(vec![
            InputBlock::new(4, Source::Silence, Source::Silence);
            1_000
        ]);
        let rendered = render_honouring_idle(instance, SHAPE, RenderConfig::default(), &script);
        script.len() - rendered.skipped
    };

    // The dsp filter over the same frames: what it says once the cutoff has arrived.
    let mut dsp = SeriesFilter::new(ChannelCount::MONO, &series(20.0), Samples::new(16));
    let run = |dsp: &mut SeriesFilter<_>, level: f64| {
        let (input, mut output) = ([level; 4], [0.0; 4]);
        let mut block = Block::new(Planes::mono(&input), PlanesMut::mono(&mut output)).unwrap();
        dsp.process(&mut block).unwrap();
    };
    run(&mut dsp, 0.5);
    for block in 1..256 {
        if block == 1_008 / 4 {
            dsp.retarget(&series(200.0)).unwrap();
        }
        run(&mut dsp, 0.0);
    }
    let Tail::Finite(tail) = dsp.tail(Db::new(-120.0)) else {
        panic!("the 200 Hz filter's tail is not finite");
    };
    let expected = 256 + tail.get().div_ceil(4);
    for _ in 256..expected {
        assert!(!dsp.is_at_rest(), "the figure ends the calls");
        run(&mut dsp, 0.0);
    }
    assert_eq!(called(false), 1_001, "the 20 Hz filter is still ringing");
    assert_eq!(called(true), expected);
}
