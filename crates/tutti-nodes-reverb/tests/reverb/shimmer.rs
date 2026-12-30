//! The shimmer: the dsp's reverb as a node, an octave up as energy at twice the frequency, the
//! latency and the ring-out as the dsp states them, the amount's control input, the checks every
//! node passes and the idle report at the dsp's exact rest.

use crate::support::{BLOCK, freeze, played};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_reverb::{FdnControls as DspControls, FdnLayout, MaxDecay, Shimmer as Dsp};
use tutti_dsp_stft::{ColaGeometry, StftGeometry};
use tutti_graph_contract::{
    InputBlock, Instance, Shape, Source, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{channel, tone};
use tutti_nodes_reverb::{HopSize, PitchShift, Shimmer, ShimmerControls, WindowLength};
use tutti_units::{Db, Latency, Mix, SampleRate, Samples, Seconds, Tail};

/// One signal input and the low, mid, high, size, diffusion, depth, rate, amount, pre-delay, width
/// and wet control inputs.
const SHAPE: Shape = Shape::new(1, 11);

/// The control input of the amount, among the controls.
const AMOUNT: usize = 7;

fn octave_up() -> PitchShift {
    PitchShift::new(1_200.0).unwrap()
}

/// A shimmer of eight lines an octave up at `amount`, every decay `decay` seconds, and its cells.
fn shimmer<F: Float + tutti_dsp_stft::FftFloat>(
    map: ChannelMap,
    decay: f64,
    amount: f64,
) -> (Shimmer<F>, ShimmerControls) {
    let (node, controls) = Shimmer::new(map, 8, MaxDecay::DEFAULT, octave_up());
    for cell in [&controls.low, &controls.mid, &controls.high] {
        cell.store(Seconds::new(decay));
    }
    controls.amount.store(Mix::new(amount).unwrap());
    (node, controls)
}

#[test]
fn the_ports_are_the_signal_then_the_eleven_control_inputs_then_the_output() {
    let (mut node, _) = shimmer::<f32>(ChannelMap::STEREO, 1.0, 0.5);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    let mut want = vec![ChannelMap::STEREO];
    want.extend([ChannelMap::MONO; 11]);
    assert_eq!(maps, want);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

/// The dsp's shimmer of the node's layout, window and controls, at rest on them.
fn dsp_shimmer(decay: f64, amount: f64) -> Dsp<f32> {
    let rate = SampleRate::HZ_48000;
    let layout = FdnLayout::tuned(rate, 8)
        .with_width(ChannelCount::STEREO)
        .with_max_decay(MaxDecay::DEFAULT);
    let geometry = ColaGeometry::try_from(StftGeometry::new(
        rate,
        WindowLength::new(Samples::new(1_024)).unwrap(),
        HopSize::new(Samples::new(256)).unwrap(),
    ))
    .unwrap();
    let mut dsp = Dsp::new(&layout, rate, octave_up(), geometry).unwrap();
    let seconds = Some(Seconds::new(decay));
    dsp.retarget_clamped(&DspControls {
        low: seconds,
        mid: seconds,
        high: seconds,
        ..DspControls::DEFAULT
    });
    dsp.set_amount(Mix::new(amount).unwrap());
    dsp.jump_to_target();
    dsp
}

#[test]
fn the_node_plays_the_dsps_shimmer_bit_for_bit() {
    let blocks = 400;
    let out = played(
        Instance::new(shimmer::<f32>(ChannelMap::MONO, 1.0, 0.7).0),
        SHAPE,
        &vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); blocks],
    );
    let mut dsp = dsp_shimmer(1.0, 0.7);
    for block in 0..blocks {
        let start = (block * BLOCK) as u64;
        let input: Vec<f32> = (start..start + BLOCK as u64)
            .map(|frame| Source::Noise(0.5).sample_at(0, 0, frame) as f32)
            .collect();
        let mut output = vec![0.0f32; 2 * BLOCK];
        let mut views = Block::new(
            Planes::mono(&input),
            PlanesMut::new(&mut output, ChannelCount::STEREO).unwrap(),
        )
        .unwrap();
        dsp.process(&mut views).unwrap();
        let heard = &out[2 * BLOCK * block..][..2 * BLOCK];
        for (n, (a, b)) in heard.iter().zip(&output).enumerate() {
            assert_eq!(*a, f64::from(*b), "block {block} sample {n}");
        }
    }
}

#[test]
fn an_octave_up_puts_energy_at_twice_the_frequency() {
    // 500 Hz at 48 kHz: the last 9600 frames hold 100 cycles of it and 200 of its octave.
    let cycles = 500.0 / 48_000.0;
    let at_the_octave = |amount| {
        let out = played(
            Instance::new(shimmer::<f64>(ChannelMap::MONO, 2.0, amount).0),
            SHAPE,
            &vec![InputBlock::new(BLOCK, Source::Sine(cycles), Source::Silence); 1_500],
        );
        let left = channel(&out, BLOCK, 2, 0);
        let from = left.len() - 9_600;
        (
            tone(&left, cycles, from, 9_600).0,
            tone(&left, 2.0 * cycles, from, 9_600).0,
        )
    };
    let (fundamental, octave) = at_the_octave(1.0);
    let (_, without) = at_the_octave(0.0);
    assert!(
        octave > 0.1 * fundamental && octave > 100.0 * without,
        "fundamental {fundamental:e}, octave {octave:e}, without the shifter {without:e}"
    );
}

#[test]
fn the_latency_is_the_dsps() {
    let (mut node, _) = shimmer::<f32>(ChannelMap::MONO, 1.0, 0.5);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(dsp_shimmer(1.0, 0.5).latency(), Latency::ZERO);
    assert_eq!(declaration.latency(), dsp_shimmer(1.0, 0.5).latency());
}

#[test]
fn the_sound_has_rung_out_at_the_dsps_tail() {
    // At an amount of 0 the loop keeps all it takes, so the figure follows the decays; at one
    // half part of it goes through the shifter.
    for amount in [0.0, 0.5] {
        let Tail::Finite(tail) = dsp_shimmer(0.2, amount).tail(Db::new(-120.0)) else {
            panic!("the dsp states a finite tail");
        };
        let mut script = vec![InputBlock::new(BLOCK, Source::Impulse(0), Source::Silence)];
        script.extend(vec![
            InputBlock::new(BLOCK, Source::Silence, Source::Silence);
            tail.get().div_ceil(BLOCK) + 150
        ]);
        let out = played(
            Instance::new(shimmer::<f64>(ChannelMap::MONO, 0.2, amount).0),
            SHAPE,
            &script,
        );
        let left = channel(&out, BLOCK, 2, 0);
        let peak = |part: &[f64]| part.iter().fold(0.0, |peak: f64, y| peak.max(y.abs()));
        assert!(peak(&left) > 1e-3, "the reverb is heard: {:e}", peak(&left));
        let after = peak(&left[tail.get()..]);
        assert!(after < 1e-6, "{after:e} after the tail of {}", tail.get());
    }
}

/// Three blocks of noise, `silent` of silence and noise again.
fn burst(silent: usize) -> Vec<InputBlock> {
    let noise = InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence);
    let mut script = vec![noise; 3];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, Source::Silence);
        silent
    ]);
    // A silent block that is not a whole number of the shifter's hops.
    script.push(InputBlock::new(37, Source::Silence, Source::Silence));
    script.extend(vec![noise; 120]);
    script
}

/// The shortest decay comes to exact rest inside the silence: the node is skipped from there, and
/// what comes after it has the bits of a node called all along, the phases of the modulation, the
/// chunks and the shifter's frames moved on.
#[test]
fn a_shimmer_reports_idle_at_rest_and_plays_on_bit_for_bit() {
    let make = || {
        let (node, controls) = shimmer::<f32>(ChannelMap::MONO, 0.05, 0.5);
        controls.depth.store(Mix::new(0.8).unwrap());
        Instance::new(node)
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &burst(2_001)).unwrap();
    assert!(summary.skipped > 500, "{summary:?}");
}

/// A decay of 5 s is far from exact rest after 2 000 blocks of silence.
#[test]
fn a_shimmer_that_still_rings_is_not_skipped() {
    let rendered = render_honouring_idle(
        Instance::new(shimmer::<f32>(ChannelMap::MONO, 5.0, 0.5).0),
        SHAPE,
        RenderConfig::default(),
        &burst(2_001),
    );
    assert_eq!((rendered.reported, rendered.skipped), (0, 0));
}

#[test]
fn an_amount_input_adds_to_the_cell() {
    let play = |cell, input| {
        let steps = vec![
            InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence)
                .with_control(AMOUNT, Source::Constant(input));
            200
        ];
        let node = shimmer::<f64>(ChannelMap::MONO, 1.0, cell).0;
        played(Instance::new(node), SHAPE, &steps)
    };
    // The node is built at the cell's value and aimed at the sum at its first frame, on the dsp's
    // ramp, so the two are compared once the ramp has arrived.
    let (moved, stored) = (play(0.25, 0.5), play(0.75, 0.0));
    let settled = moved.len() / 2;
    let difference = |a: &[f64], b: &[f64]| {
        a[settled..]
            .iter()
            .zip(&b[settled..])
            .fold(0.0, |peak: f64, (a, b)| peak.max((a - b).abs()))
    };
    let other = play(0.25, 0.0);
    assert!(difference(&moved, &stored) < 1e-4);
    assert!(difference(&moved, &other) > 1e-2);
}

/// The shimmer with its cells moving on every block.
fn moving<F: Float + tutti_dsp_stft::FftFloat>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = shimmer::<F>(map, 1.0, 0.5);
    Instance::new(node).with_tweak(move |block| {
        controls
            .low
            .store(Seconds::new(0.4 + 0.3 * (block % 5) as f64));
        controls
            .amount
            .store(Mix::new(0.25 * (block % 5) as f64).unwrap());
    })
}

fn every_check<F: Float + tutti_dsp_stft::FftFloat>(map: ChannelMap) {
    let config = RenderConfig::default();
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_shimmer_passes_the_checks_at_f32_stereo() {
    every_check::<f32>(ChannelMap::STEREO);
}

#[test]
fn the_shimmer_passes_the_checks_at_f64_mono() {
    every_check::<f64>(ChannelMap::MONO);
}

#[test]
fn the_shimmer_passes_the_checks_in_blocks_of_one_frame() {
    let config = RenderConfig::new(
        SampleRate::HZ_44100,
        MaxBlock::new(Samples::new(1)).unwrap(),
        RenderMode::Realtime,
    );
    let make = || moving::<f32>(ChannelMap::MONO);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
}

#[test]
fn the_two_widths_play_the_same_shimmer() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-3,
    )
    .unwrap();
}

/// The shimmer at an amount of 0, which alone goes round for ever when frozen.
fn freezing(at: Option<u64>) -> Instance<f64> {
    let (node, controls) = shimmer::<f64>(ChannelMap::MONO, 1.0, 0.0);
    let instance = Instance::new(node);
    match at {
        Some(at) => instance.with_tweak_at(at, move || controls.frozen.store(true)),
        None => instance,
    }
}

#[test]
fn a_freeze_of_a_shimmer_is_taken_at_the_next_grid_point_and_holds_the_sound() {
    freeze::a_write_is_taken_at_the_next_grid_point(freezing, SHAPE, 2);
}
