//! The pitch shifter over a window of 1024 frames and a hop of 256, whose latency is 1050 frames:
//! the window and the dsp's lead of 26.

use tutti_buffers::{ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_stft as dsp;
use tutti_graph_contract::{
    Change, Gap, InputBlock, Instance, LatencyBy, Shape, Source, every_change_wakes,
    f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_knob, sound_between_silences, writes_every_output_sample,
};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_contract::{amplitude, assert_near, assert_same_bits, played, script};
use tutti_nodes_spectral::{HopSize, PitchShifter, PitchShifterControls, WindowLength};
use tutti_units::{Db, Latency, Mix, SampleRate, Samples, Semitones, StretchFactor, Tail};

/// The signal and the semitones and mix control inputs.
const SHAPE: Shape = Shape::new(1, 2);

/// How far down the dsp's tail is asked for, as the nodes ask: 120 dB.
const FLOOR: Db = Db::new(-120.0);

const WINDOW: usize = 1_024;
const HOP: usize = 256;
const LATENCY: usize = 1_050;
/// 64 cycles in 4096 frames: 750 Hz at 48 kHz.
const PITCH: f64 = 64.0 / 4_096.0;

fn window() -> WindowLength {
    WindowLength::new(Samples::new(WINDOW)).unwrap()
}

fn hop() -> HopSize {
    HopSize::new(Samples::new(HOP)).unwrap()
}

fn shifter<F: Float + tutti_nodes_spectral::FftFloat>(
    map: ChannelMap,
    semitones: f64,
    mix: f64,
) -> (PitchShifter<F>, PitchShifterControls) {
    PitchShifter::new(
        map,
        window(),
        hop(),
        Semitones::new(semitones),
        Mix::new(mix).unwrap(),
    )
    .expect("a geometry")
}

fn mono(semitones: f64, mix: f64) -> Instance<f64> {
    Instance::new(shifter::<f64>(ChannelMap::MONO, semitones, mix).0)
}

/// The dsp shifter at the same geometry, the oracle of the latency and the tail.
fn dsp_shifter(cents: f64) -> dsp::PitchShifter<f64> {
    let geometry = dsp::ColaGeometry::try_from(dsp::StftGeometry::new(
        SampleRate::HZ_48000,
        window(),
        hop(),
    ))
    .unwrap();
    let mut shifter = dsp::PitchShifter::new(ChannelCount::MONO, geometry);
    shifter.retarget(
        StretchFactor::UNITY,
        dsp::PitchShift::new(cents).expect("a shift"),
    );
    shifter
}

/// The last 4096 frames of 24 blocks of 512 of a sine at [`PITCH`].
fn shifted(instance: Instance<f64>, control: Source) -> Vec<f64> {
    let steps =
        [InputBlock::new(512, Source::Sine(PITCH), Source::Silence).with_control(0, control); 24];
    let out = played(instance, SHAPE, &steps);
    out[out.len() - 4_096..].to_vec()
}

/// The amplitude of `cycles` per frame in the last 4096 frames of a run of 24 blocks.
fn at(out: &[f64], cycles: f64) -> f64 {
    // `amplitude` reads a sine from frame 0 of the script; 8192 frames before the window are a
    // whole number of cycles of each frequency read here.
    amplitude(out, cycles, 4_096)
}

#[test]
fn the_declared_latency_is_the_dsp_shifters() {
    let (mut node, _) = shifter::<f64>(ChannelMap::MONO, 0.0, 1.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.latency(), dsp_shifter(0.0).latency());
    assert_eq!(
        declaration.latency(),
        Latency::new(Samples::new(LATENCY)).unwrap()
    );
}

#[test]
fn an_octave_up_and_down_moves_a_sine_to_twice_and_half_its_frequency() {
    for (semitones, ratio) in [(12.0, 2.0), (-12.0, 0.5)] {
        let out = shifted(mono(semitones, 1.0), Source::Silence);
        assert_near(at(&out, ratio * PITCH), 1.0, 0.05, "the shifted sine");
        assert_near(at(&out, PITCH), 0.0, 0.05, "the input's pitch");
    }
}

#[test]
fn a_shift_past_two_octaves_reads_as_two_octaves() {
    let beyond = shifted(mono(100.0, 1.0), Source::Silence);
    let limit = shifted(mono(24.0, 1.0), Source::Silence);
    assert_same_bits(&beyond, &limit, "100 and 24 semitones");
    assert_near(at(&limit, 4.0 * PITCH), 1.0, 0.1, "two octaves up");
}

#[test]
fn a_mix_of_zero_is_the_input_late_by_the_latency_to_the_bit() {
    let input = Source::Noise(0.5);
    let out = played(
        mono(12.0, 0.0),
        SHAPE,
        &script(8, 512, input, Source::Silence),
    );
    for (n, y) in out.iter().enumerate() {
        let want = n
            .checked_sub(LATENCY)
            .map_or(0.0, |m| input.sample_at(0, 0, m as u64));
        assert_eq!(y.to_bits(), want.to_bits(), "frame {n}");
    }
}

#[test]
fn a_mix_of_a_half_gives_half_of_the_input_and_half_of_the_shifted_sine() {
    let out = shifted(mono(12.0, 0.5), Source::Silence);
    assert_near(at(&out, PITCH), 0.5, 0.03, "the dry half");
    assert_near(at(&out, 2.0 * PITCH), 0.5, 0.03, "the shifted half");
}

#[test]
fn each_control_input_gives_the_output_of_the_cell_at_the_moved_value() {
    let play = |semitones: f64, mix: f64, inputs: [f64; 2]| {
        let step = InputBlock::new(512, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Constant(inputs[0]))
            .with_control(1, Source::Constant(inputs[1]));
        played(mono(semitones, mix), SHAPE, &[step; 10])
    };
    assert_same_bits(
        &play(0.0, 1.0, [7.0, 0.0]),
        &play(7.0, 1.0, [0.0, 0.0]),
        "semitones",
    );
    assert_same_bits(
        &play(7.0, 0.25, [0.0, 0.5]),
        &play(7.0, 0.75, [0.0, 0.0]),
        "mix",
    );
}

#[test]
fn a_mix_written_while_sound_plays_reaches_its_value_in_one_grid_step() {
    // A shift of 0 and a constant input: dry and wet are both 1 once the stream is full, so the
    // ramp is read against a mix of 0 and a half wet of an octave.
    let play = |write: bool| {
        let (node, controls) = shifter::<f64>(ChannelMap::MONO, 12.0, 0.0);
        let instance = Instance::new(node).with_tweak_at(4_096, move || {
            if write {
                controls.mix.store(Mix::WET);
            }
        });
        played(
            instance,
            SHAPE,
            &script(10, 512, Source::Sine(PITCH), Source::Silence),
        )
    };
    let (dry, moved) = (play(false), play(true));
    let wet = played(
        mono(12.0, 1.0),
        SHAPE,
        &script(10, 512, Source::Sine(PITCH), Source::Silence),
    );
    assert_same_bits(&dry[..4_096], &moved[..4_096], "before the write");
    // The third frame of the ramp: 3/16 of the way.
    let n = 4_096 + 2;
    assert_near(
        moved[n],
        dry[n] + 3.0 / 16.0 * (wet[n] - dry[n]),
        1e-9,
        "the third frame",
    );
    assert_same_bits(&wet[4_112..], &moved[4_112..], "after 16 frames");
}

/// The blocks of 64 frames the node is called for in a silence that follows 8 blocks of noise, at
/// `semitones`.
fn called_in_silence(semitones: f64) -> usize {
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(200, 64, Source::Silence, Source::Silence));
    let rendered =
        render_honouring_idle(mono(semitones, 1.0), SHAPE, RenderConfig::default(), &steps);
    200 - rendered.skipped
}

#[test]
fn the_node_reports_after_the_latency_and_the_dsps_tail() {
    for (semitones, cents) in [(0.0, 0.0), (-24.0, -2_400.0)] {
        let Tail::Finite(tail) = dsp_shifter(cents).tail(FLOOR) else {
            panic!("a finite tail");
        };
        // The first frame past the ring-out is the `LATENCY + tail + 1`th silent one.
        assert_eq!(
            called_in_silence(semitones),
            (LATENCY + tail.get()) / 64 + 1,
            "{semitones}"
        );
    }
}

#[test]
fn the_output_ends_within_the_latency_and_the_tail() {
    // The sound ends at frame 512; past it and the latency and the dsp's tail the stream of a node
    // that is never skipped is exactly zero.
    let Tail::Finite(tail) = dsp_shifter(700.0).tail(FLOOR) else {
        panic!("a finite tail");
    };
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(200, 64, Source::Silence, Source::Silence));
    let out = played(mono(7.0, 1.0), SHAPE, &steps);
    let end = 512 + LATENCY + tail.get();
    assert!(out[end..].iter().all(|&y| y == 0.0), "sound past {end}");
    assert!(out[end - 256..end].iter().any(|&y| y != 0.0), "ended early");
}

/// The blocks of `block` frames or less that cover `frames` frames of `signal`.
fn stretch(frames: usize, block: usize, signal: Source) -> Vec<InputBlock> {
    let mut steps = script(frames / block, block, signal, Source::Silence);
    if !frames.is_multiple_of(block) {
        steps.push(InputBlock::new(frames % block, signal, Source::Silence));
    }
    steps
}

#[test]
fn a_stream_that_rested_plays_on_as_the_dsps_shifter_run_through_the_silence() {
    // Sound, a silence longer than the ring-out, and sound from frame 9_101, inside a block.
    let play = |mix: f64, block: usize, after: usize| {
        let mut steps = stretch(901, block, Source::Noise(0.5));
        steps.extend(stretch(8_200, block, Source::Silence));
        steps.extend(stretch(3_000, block, Source::Noise(0.5)));
        steps.extend(stretch(after, block, Source::Silence));
        played(mono(7.0, mix), SHAPE, &steps)
    };
    // The dry side is the input, the latency late.
    let input = play(0.0, 64, LATENCY)[LATENCY..].to_vec();
    let mut shifter = dsp_shifter(700.0);
    let mut wet = vec![0.0; input.len()];
    shifter
        .process(
            Planes::new(&input, ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut wet, ChannelCount::MONO).unwrap(),
        )
        .unwrap();
    for block in [1, 17, 64, 512] {
        let node = play(1.0, block, 0);
        assert_same_bits(&node[9_101..], &wet[9_101..], "after the rest");
    }
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits() {
    let summary = idle_is_honest(
        || {
            let (node, controls) = shifter::<f32>(ChannelMap::STEREO, -5.0, 0.5);
            Instance::new(node).with_tweak_at(64 * 120, move || {
                controls.semitones.store(Semitones::new(-24.0));
                controls.mix.store(Mix::WET);
            })
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 200),
    )
    .unwrap();
    assert!(summary.skipped > 100, "skipped {}", summary.skipped);
}

#[test]
fn every_cell_wakes_a_skipped_shifter() {
    every_change_wakes(
        || {
            // A shift, so that the mix has two sounds to choose between.
            let (node, controls) = shifter::<f64>(ChannelMap::MONO, 5.0, 0.5);
            let PitchShifterControls { semitones, mix } = controls;
            let writes = vec![
                Change::new("semitones", move || semitones.store(Semitones::new(7.0))),
                Change::new("mix", move || mix.store(Mix::WET)),
            ];
            (Instance::new(node), writes)
        },
        SHAPE,
        0,
        RenderConfig::default(),
        Gap::new(300)
            .with_signal(Source::Noise(0.5))
            .with_block(64)
            .with_after(40),
        0.0,
    )
    .unwrap();
}

/// A shifter whose cells move before every block.
fn moving<F: Float + tutti_nodes_spectral::FftFloat>(map: ChannelMap) -> Instance<F> {
    let (node, controls) = shifter::<F>(map, 0.0, 0.5);
    Instance::new(node).with_tweak(move |block| {
        controls
            .semitones
            .store(Semitones::new((block % 9) as f64 * 3.0 - 12.0));
        controls
            .mix
            .store(Mix::new(0.2 * (block % 6) as f64).unwrap());
    })
}

fn every_check<F: Float + tutti_nodes_spectral::FftFloat>(map: ChannelMap, config: RenderConfig) {
    let make = || moving::<F>(map);
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn the_shifter_passes_the_checks_at_f32() {
    every_check::<f32>(ChannelMap::MONO, RenderConfig::default());
    every_check::<f32>(ChannelMap::STEREO, RenderConfig::default());
}

#[test]
fn the_shifter_passes_the_checks_at_f64() {
    every_check::<f64>(ChannelMap::MONO, RenderConfig::default());
    every_check::<f64>(ChannelMap::STEREO, RenderConfig::default());
}

#[test]
fn the_shifter_passes_the_checks_in_blocks_of_one_frame_and_at_the_largest_block() {
    for max in [1, 16, 17, 4096] {
        every_check::<f32>(
            ChannelMap::MONO,
            RenderConfig::new(
                SampleRate::HZ_44100,
                MaxBlock::new(Samples::new(max)).unwrap(),
                RenderMode::Realtime,
            ),
        );
    }
}

#[test]
fn an_impulse_through_a_shift_of_zero_is_centred_on_the_latency() {
    latency_is_as_declared(
        || mono(0.0, 1.0),
        SHAPE,
        RenderConfig::default(),
        LatencyBy::Centre,
    )
    .unwrap();
    latency_is_as_declared(
        || mono(0.0, 0.5),
        SHAPE,
        RenderConfig::default(),
        LatencyBy::Centre,
    )
    .unwrap();
}

#[test]
fn a_shifter_first_called_mid_stream_matches_one_called_through_silence() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || {
                let (node, controls) = shifter::<f64>(ChannelMap::MONO, 0.0, 1.0);
                Instance::new(node).with_tweak_at(0, move || {
                    controls.semitones.store(Semitones::new(7.0));
                    controls.mix.store(Mix::new(0.75).unwrap());
                })
            },
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

#[test]
fn the_two_widths_play_the_same_shifter_stream() {
    f32_agrees_with_f64(
        || moving::<f32>(ChannelMap::STEREO),
        || moving::<f64>(ChannelMap::STEREO),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-4,
    )
    .unwrap();
}

#[test]
fn a_window_and_hop_that_do_not_overlap_add_are_refused() {
    let hop = HopSize::new(Samples::new(WINDOW)).unwrap();
    let refused = PitchShifter::<f32>::new(
        ChannelMap::MONO,
        window(),
        hop,
        Semitones::new(0.0),
        Mix::WET,
    );
    assert!(refused.is_err());
}

#[test]
fn the_ports_are_the_signal_then_the_semitones_then_the_mix_then_the_output() {
    let (mut node, _) = shifter::<f32>(ChannelMap::STEREO, 0.0, 1.0);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    assert_eq!(
        maps,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, m)| *m)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

#[test]
fn a_shift_raised_during_the_ring_out_does_not_cut_it_short() {
    // The sound ends at frame 512 with the shift two octaves down; the shift then goes to 0, whose
    // tail is shorter. Frames made before the write still sound past that shorter figure.
    let Tail::Finite(short) = dsp_shifter(0.0).tail(FLOOR) else {
        panic!("a finite tail");
    };
    let (node, controls) = shifter::<f64>(ChannelMap::MONO, -24.0, 1.0);
    let instance = Instance::new(node).with_tweak_at(1_600, move || {
        controls.semitones.store(Semitones::new(0.0));
    });
    let mut steps = script(8, 64, Source::Noise(0.5), Source::Silence);
    steps.extend(script(200, 64, Source::Silence, Source::Silence));
    let out = played(instance, SHAPE, &steps);
    let cut = 512 + LATENCY + short.get();
    assert!(out[cut..].iter().any(|&y| y != 0.0), "nothing past {cut}");
}
