//! The separation over a window of 1024 frames and a hop of 256 for what it does to a click train
//! and a sine, and over a window of 256 and a hop of 64 for the checks every node passes.

use crate::drive::{assert_rests_into_a_new_stream, drive, drive_writing, energy, late};
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask as dsp;
use tutti_dsp_stft::{ColaGeometry, StftGeometry};
use tutti_graph_contract::{
    Change, Gap, InputBlock, Instance, Shape, Source, every_change_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{assert_near, assert_same_bits, script};
use tutti_nodes_spectral::{
    FftFloat, HopSize, Hpss, HpssConfig, HpssControls, KernelLength, Margin, MaskKind, MaskRule,
    Power, WindowLength,
};
use tutti_units::{SampleRate, Samples};

const SHAPE: Shape = Shape::new(1, 2);

/// 64 cycles in 4096 frames: 750 Hz at 48 kHz.
const PITCH: f64 = 64.0 / 4_096.0;

fn window(frames: usize) -> WindowLength {
    WindowLength::new(Samples::new(frames)).unwrap()
}

/// A hop of a quarter of the window.
fn hop(window: usize) -> HopSize {
    HopSize::new(Samples::new(window / 4)).unwrap()
}

fn controlled<F: Float + FftFloat>(
    map: ChannelMap,
    frames: usize,
    config: HpssConfig,
) -> (Hpss<F>, HpssControls) {
    Hpss::new(map, window(frames), hop(frames), config).expect("a separation")
}

fn separation<F: Float + FftFloat>(map: ChannelMap, frames: usize, config: HpssConfig) -> Hpss<F> {
    controlled(map, frames, config).0
}

fn instance<F: Float + FftFloat>(map: ChannelMap) -> Instance<F> {
    Instance::new(separation::<F>(map, 256, HpssConfig::default()))
}

#[test]
fn a_sine_comes_out_harmonic_and_a_click_train_percussive() {
    // A window of 1024 and 8 hops of 256.
    const LATENCY: usize = 3_072;
    let frames = 32_768;
    let sine: Vec<f64> = (0..frames)
        .map(|n| 0.25 * Source::Sine(PITCH).sample_at(0, 0, n as u64))
        .collect();
    // A click every 4800 frames, 10 a second at 48 kHz.
    let clicks: Vec<f64> = (0..frames)
        .map(|n| f64::from(u8::from(n % 4_800 == 2_400)))
        .collect();
    let input: Vec<f64> = sine.iter().zip(&clicks).map(|(a, b)| a + b).collect();
    let out = drive(
        separation::<f64>(ChannelMap::MONO, 1_024, HpssConfig::default()),
        RenderConfig::default(),
        std::slice::from_ref(&input),
    );
    let (harmonic, percussive) = (&out[0], &out[1]);
    let (sine, clicks, input) = (
        late(&sine, LATENCY),
        late(&clicks, LATENCY),
        late(&input, LATENCY),
    );
    for n in 0..frames {
        assert_near(harmonic[n] + percussive[n], input[n], 1e-9, "the two parts");
    }
    // The stretch past the first medians.
    let from = 8_192;
    let off = |out: &[f64], want: &[f64]| {
        let residual: Vec<f64> = out.iter().zip(want).map(|(y, x)| y - x).collect();
        energy(&residual[from..])
    };
    let (of_sine, of_clicks) = (energy(&sine[from..]), energy(&clicks[from..]));
    let harmonic_error = off(harmonic, &sine) / of_sine;
    let percussive_error = off(percussive, &clicks) / of_clicks;
    // Each part is its signal: the harmonic output is the sine within -40 dB, the percussive one
    // the click train within -20 dB.
    assert!(harmonic_error < 1e-4, "{harmonic_error}");
    assert!(percussive_error < 1e-2, "{percussive_error}");
}

fn dsp_separation(config: HpssConfig, part: dsp::Part) -> dsp::Hpss<f64> {
    let geometry = ColaGeometry::try_from(StftGeometry::new(
        SampleRate::HZ_48000,
        window(256),
        hop(256),
    ))
    .unwrap();
    dsp::Hpss::new(ChannelCount::MONO, geometry, config, part)
}

/// The part of `input` a dsp separation writes, `change` made to it before frame `at`.
fn dsp_changed(
    config: HpssConfig,
    part: dsp::Part,
    input: &[f64],
    at: usize,
    change: impl FnOnce(&mut dsp::Hpss<f64>),
) -> Vec<f64> {
    let mut hpss = dsp_separation(config, part);
    let mut out = vec![0.0; input.len()];
    let (before, after) = out.split_at_mut(at);
    hpss.process(Planes::mono(&input[..at]), PlanesMut::mono(before))
        .unwrap();
    change(&mut hpss);
    hpss.process(Planes::mono(&input[at..]), PlanesMut::mono(after))
        .unwrap();
    out
}

/// The part of `input` a dsp separation writes, fed in one call.
fn dsp_part(config: HpssConfig, part: dsp::Part, input: &[f64]) -> Vec<f64> {
    dsp_changed(config, part, input, 0, |_| {})
}

#[test]
fn each_output_is_the_dsps_part_to_the_bit_through_its_ring_out() {
    let other = HpssConfig::new(
        KernelLength::new(9).unwrap(),
        KernelLength::new(31).unwrap(),
        MaskRule::Binary(Margin::new(2.0).unwrap()),
    );
    let input: Vec<f64> = (0..8_192)
        .map(|n| match n {
            0..2_048 => Source::Noise(0.5).sample_at(0, 0, n),
            _ => 0.0,
        })
        .collect();
    for config in [HpssConfig::default(), other] {
        let out = drive(
            separation::<f64>(ChannelMap::MONO, 256, config),
            RenderConfig::default(),
            std::slice::from_ref(&input),
        );
        for (port, part) in [dsp::Part::Harmonic, dsp::Part::Percussive]
            .into_iter()
            .enumerate()
        {
            let want = dsp_part(config, part, &input);
            assert!(want.iter().any(|&y| y != 0.0), "{part:?}");
            assert_same_bits(&out[port], &want, "the dsp's part");
        }
    }
}

/// A separation built with a longest window along time of 33 frames has the latency of 33, 16 hops
/// of 64 past the window, whatever shorter window is in force, and gives the dsp's parts; a window
/// past the longest reads as the longest.
#[test]
fn the_window_along_time_moves_under_the_longest_ones_latency() {
    let longest = KernelLength::new(33).unwrap();
    let input = mixture();
    for (written, in_force) in [(5, 5), (33, 33), (65, 33)] {
        let (node, controls) = controlled::<f64>(ChannelMap::MONO, 256, HpssConfig::default());
        let mut node = node.with_longest_time(longest);
        controls.time.store(KernelLength::new(written).unwrap());
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        assert_eq!(declaration.latency().get(), Samples::new(256 + 16 * 64));
        let out = drive(node, RenderConfig::default(), std::slice::from_ref(&input));
        let mut want =
            dsp_separation(HpssConfig::default(), dsp::Part::Harmonic).with_longest_time(longest);
        want.set_time(KernelLength::new(in_force).unwrap());
        let mut harmonic = vec![0.0; input.len()];
        want.process(Planes::mono(&input), PlanesMut::mono(&mut harmonic))
            .unwrap();
        assert_same_bits(&out[0], &harmonic, "the dsp's part");
    }
}

/// The frame a control moves at, in the middle of the sound.
const MOVED_AT: usize = 4_096;

/// A sine and noise, so each mask rule and window has something to tell apart.
fn mixture() -> Vec<f64> {
    (0..8_192)
        .map(|n| {
            0.3 * Source::Sine(PITCH).sample_at(0, 0, n) + Source::Noise(0.3).sample_at(0, 0, n)
        })
        .collect()
}

/// Panics unless the outputs `out` are the two parts of a dsp separation of `config` that
/// `change` moved at [`MOVED_AT`], and not those of one nothing moved.
fn assert_moved(
    out: &[Vec<f64>],
    config: HpssConfig,
    change: impl Fn(&mut dsp::Hpss<f64>),
    what: &str,
) {
    let input = mixture();
    let mut heard = false;
    for (port, part) in [dsp::Part::Harmonic, dsp::Part::Percussive]
        .into_iter()
        .enumerate()
    {
        let want = dsp_changed(config, part, &input, MOVED_AT, &change);
        assert_same_bits(&out[port], &want, what);
        heard |= want != dsp_part(config, part, &input);
    }
    assert!(heard, "{what}: the move changes nothing");
}

/// The default windows under a binary mask with no margin.
fn binary() -> HpssConfig {
    let default = HpssConfig::default();
    HpssConfig::new(
        default.time,
        default.frequency,
        MaskRule::Binary(Margin::NONE),
    )
}

#[test]
fn each_control_of_a_separation_moves_a_running_stream_as_the_dsps_setter_does() {
    let soft = HpssConfig::default();
    let written = |config, write: fn(&HpssControls)| {
        let (node, controls) = controlled::<f64>(ChannelMap::MONO, 256, config);
        drive_writing(
            node,
            RenderConfig::default(),
            &[mixture()],
            MOVED_AT,
            move || write(&controls),
        )
    };
    let out = written(soft, |c| c.mask.store(MaskKind::Binary));
    let change = |h: &mut dsp::Hpss<f64>| h.set_rule(MaskRule::Binary(Margin::NONE));
    assert_moved(&out, soft, change, "the mask");
    let out = written(binary(), |c| c.margin.store(Margin::new(3.0).unwrap()));
    let margin = MaskRule::Binary(Margin::new(3.0).unwrap());
    assert_moved(&out, binary(), |h| h.set_rule(margin), "the margin");
    let out = written(soft, |c| c.power.store(Power::new(8.0).unwrap()));
    let power = MaskRule::Soft(Power::new(8.0).unwrap());
    assert_moved(&out, soft, |h| h.set_rule(power), "the power");
    let narrow = KernelLength::new(3).unwrap();
    let out = written(soft, |c| {
        c.frequency.store(KernelLength::new(3).unwrap());
    });
    assert_moved(&out, soft, |h| h.set_frequency(narrow), "the frequency");
    let out = written(soft, |c| c.time.store(KernelLength::new(3).unwrap()));
    assert_moved(&out, soft, |h| h.set_time(narrow), "the time");
}

#[test]
fn each_control_input_of_a_separation_adds_to_its_cell_on_the_grid() {
    let offset = |by: f64| -> Vec<f64> {
        (0..8_192)
            .map(|n| if n < MOVED_AT { 0.0 } else { by })
            .collect()
    };
    let silent = vec![0.0; 8_192];
    let played = |config, inputs: [Vec<f64>; 3]| {
        drive(
            separation::<f64>(ChannelMap::MONO, 256, config),
            RenderConfig::default(),
            &inputs,
        )
    };
    let out = played(binary(), [mixture(), offset(2.0), silent.clone()]);
    let margin = MaskRule::Binary(Margin::new(3.0).unwrap());
    assert_moved(&out, binary(), |h| h.set_rule(margin), "the margin input");
    let soft = HpssConfig::default();
    let out = played(soft, [mixture(), silent, offset(6.0)]);
    let power = MaskRule::Soft(Power::new(8.0).unwrap());
    assert_moved(&out, soft, |h| h.set_rule(power), "the power input");
}

#[test]
fn every_cell_of_the_separation_wakes_it() {
    // A binary mask reads the margin and a soft one the power, so each has its own run.
    for soft in [false, true] {
        every_change_wakes(
            || {
                let config = if soft {
                    HpssConfig::default()
                } else {
                    binary()
                };
                let (node, controls) = controlled::<f64>(ChannelMap::MONO, 256, config);
                let HpssControls {
                    mask,
                    margin,
                    power,
                    frequency,
                    time,
                } = controls;
                let power = Change::new("power", move || power.store(Power::new(8.0).unwrap()));
                let margin =
                    Change::new("margin", move || margin.store(Margin::new(3.0).unwrap()));
                let (power, margin) = if soft {
                    let margin = margin.cannot_be_heard("a soft mask reads no margin");
                    (power, margin)
                } else {
                    let power = power.cannot_be_heard("a binary mask reads no power");
                    (power, margin)
                };
                let other = if soft {
                    MaskKind::Binary
                } else {
                    MaskKind::Soft
                };
                let writes = vec![
                    margin,
                    power,
                    Change::new("mask", move || mask.store(other)),
                    Change::new("frequency", move || {
                        frequency.store(KernelLength::ONE);
                    }),
                    Change::new("time", move || time.store(KernelLength::ONE)),
                ];
                (Instance::new(node), writes)
            },
            SHAPE,
            3,
            RenderConfig::default(),
            Gap::new(320),
            0.0,
        )
        .unwrap();
    }
}

#[test]
fn the_separation_reports_after_the_latency_and_the_dsps_tail() {
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(100, 64, Source::Silence, Source::Silence));
    let rendered = render_honouring_idle(
        instance::<f64>(ChannelMap::MONO),
        SHAPE,
        RenderConfig::default(),
        &steps,
    );
    // The first block that ends past the latency of 768 and the tail of 255.
    assert_eq!(100 - rendered.skipped, (768 + 255) / 64 + 1);
}

#[test]
fn honouring_a_separations_idle_reports_gives_the_same_bits() {
    let summary = idle_is_honest(
        || instance::<f32>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 200),
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {}", summary.skipped);
}

#[test]
fn a_separation_skipped_after_its_control_input_ends_takes_its_cells() {
    // No lookahead and a hop of 4 frames, so analysis frames fall between a call that starts off
    // the grid and its first grid point.
    let config = HpssConfig::new(
        KernelLength::ONE,
        KernelLength::new(9).unwrap(),
        MaskRule::Binary(Margin::NONE),
    );
    let driven = |frames, signal| {
        InputBlock::new(frames, signal, Source::Silence).with_control(0, Source::Constant(9.0))
    };
    let silent = |frames| InputBlock::new(frames, Source::Silence, Source::Silence);
    // The margin input stays on while the signal ends, and ends in a call of 3 frames, which holds
    // no grid point: the call reports idle with no grid point to read the cell at.
    let mut steps = vec![driven(64, Source::Noise(0.5)); 4];
    steps.extend(vec![driven(64, Source::Silence); 10]);
    steps.push(driven(1, Source::Silence));
    steps.push(silent(3));
    // The sound comes back 4 frames into a cell of the grid.
    steps.push(silent(64));
    steps.push(InputBlock::new(64, Source::Noise(0.5), Source::Silence));
    steps.extend(vec![silent(64); 8]);
    let summary = idle_is_honest(
        || Instance::new(separation::<f64>(ChannelMap::MONO, 16, config)),
        SHAPE,
        RenderConfig::default(),
        &steps,
    )
    .unwrap();
    assert!(summary.skipped > 0, "never skipped");
}

#[test]
fn a_separation_that_rested_starts_again_as_a_new_one_whatever_the_blocks_are() {
    assert_rests_into_a_new_stream(
        || separation::<f64>(ChannelMap::MONO, 256, HpssConfig::default()),
        1,
    );
}

fn every_check<F: Float + FftFloat>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || instance::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
}

#[test]
fn the_separation_passes_the_checks_at_both_widths() {
    every_check::<f32>(ChannelMap::MONO);
    every_check::<f32>(ChannelMap::STEREO);
    every_check::<f64>(ChannelMap::STEREO);
}

#[test]
fn a_separation_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || instance::<f64>(ChannelMap::MONO),
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn the_two_widths_play_the_same_separation() {
    f32_agrees_with_f64(
        || instance::<f32>(ChannelMap::STEREO),
        || instance::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-4,
    )
    .unwrap();
}
