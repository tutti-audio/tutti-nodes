//! The dynamic equalizer: the cut or the lift at the centre at a stated level, the key, the control
//! inputs and idle.

use crate::support::{
    BLOCK, amplitude, assert_near, assert_widths_agree, block_after_silence, blocks,
    driven_between_silences, driven_is_the_same_at_every_cut, every_check, first_frame_acted_on,
    honest_idle_skips, idle_of, idle_script, played_unwired, skipping_equals_running,
    sound_between_silences, zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_dynamics::{DynamicEq as Dsp, DynamicEqControls as DspControls, DynamicEqSignals};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source, first_call_equals_silence_before};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Node, RenderConfig, RenderMode};
use tutti_nodes_contract::render_honouring_idle;
use tutti_nodes_dynamics::{DynamicEq, DynamicEqControls, DynamicMode, Key};
use tutti_units::{CompressionRatio, Db, Hz, Q, Samples, Seconds};

const OWN: Shape = Shape::new(1, 7);
const SIDE_CHAIN: Shape = Shape::new(2, 7);

/// A sine of amplitude 1 at 1 kHz at the rate of the tests: a level of 0 dB in the band at 1 kHz.
const CENTRE: Source = Source::Sine(1_000.0 / 48_000.0);

/// A sine of amplitude 1 at 12 kHz, three and a half octaves over the band.
const FAR: Source = Source::Sine(12_000.0 / 48_000.0);

/// A mono band at 1 kHz moving `mode` with a threshold of -20 dB, 4:1, times of 2 ms and a range of
/// 24 dB, and its cells.
fn band<F: Float>(key: Key, mode: DynamicMode) -> (DynamicEq<F>, DynamicEqControls) {
    let (node, controls) = DynamicEq::new(ChannelMap::MONO, key, mode);
    controls.centre.store(Hz::new(1_000.0));
    controls.quality.store(Q::BUTTERWORTH);
    controls.threshold.store(Db::new(-20.0));
    controls.ratio.store(CompressionRatio::new(4.0).unwrap());
    controls.attack.store(Seconds::new(0.002));
    controls.release.store(Seconds::new(0.002));
    controls.range.store(Db::new(24.0));
    (node, controls)
}

fn moving<F: Float>(map: ChannelMap, key: Key, mode: DynamicMode) -> Instance<F> {
    let (node, controls) = DynamicEq::<F>::new(map, key, mode);
    Instance::new(node).with_tweak(move |block| {
        controls
            .centre
            .store(Hz::new(500.0 * (1 + block % 4) as f64));
        controls
            .quality
            .store(Q::new(0.5 + (block % 3) as f64).unwrap());
        controls
            .threshold
            .store(Db::new(-6.0 * (1 + block % 5) as f64));
        controls
            .ratio
            .store(CompressionRatio::new(1.0 + (block % 4) as f64).unwrap());
        controls
            .attack
            .store(Seconds::new(0.001 * (1 + block % 3) as f64));
        controls
            .release
            .store(Seconds::new(0.001 * (1 + block % 5) as f64));
        controls.range.store(Db::new(6.0 * (1 + block % 4) as f64));
    })
}

#[test]
fn the_dynamic_eq_passes_the_checks() {
    for mode in [DynamicMode::Downward, DynamicMode::Upward] {
        every_check::<f32>(|| moving(ChannelMap::MONO, Key::Own, mode), OWN);
        every_check::<f64>(
            || moving(ChannelMap::STEREO, Key::SideChain, mode),
            SIDE_CHAIN,
        );
    }
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO, Key::Own, DynamicMode::Downward),
        || moving::<f64>(ChannelMap::STEREO, Key::Own, DynamicMode::Downward),
        OWN,
        1e-3,
    );
}

/// The peak of the last 480 frames of `node` over 40 blocks of 480 frames of `step`.
fn steady_peak(node: impl Node<f64> + 'static, shape: Shape, step: InputBlock) -> f64 {
    let out = played_unwired(node, shape, &blocks(40, step));
    out[out.len() - 480..]
        .iter()
        .fold(0.0, |peak, x: &f64| peak.max(x.abs()))
}

#[test]
fn a_band_level_over_the_threshold_cuts_the_centre_by_the_height_over_it_times_one_less_the_inverse_ratio()
 {
    // A sine of 0 dB at the centre is 20 dB over the threshold of -20 dB: at 4:1 the band is cut by
    // 15 dB, under the range of 24 dB, and the bell at its centre is the cut.
    let peak = steady_peak(
        band::<f64>(Key::Own, DynamicMode::Downward).0,
        OWN,
        InputBlock::new(480, CENTRE, Source::Silence),
    );
    assert_near(
        peak,
        amplitude(-15.0),
        0.01 * amplitude(-15.0),
        "a cut of 15 dB",
    );
}

#[test]
fn the_cut_stops_at_the_range() {
    let (node, controls) = band::<f64>(Key::Own, DynamicMode::Downward);
    controls.range.store(Db::new(9.0));
    let peak = steady_peak(node, OWN, InputBlock::new(480, CENTRE, Source::Silence));
    assert_near(
        peak,
        amplitude(-9.0),
        0.01 * amplitude(-9.0),
        "a cut of 9 dB",
    );
}

#[test]
fn a_band_level_under_the_threshold_is_not_cut() {
    let (node, controls) = band::<f64>(Key::Own, DynamicMode::Downward);
    controls.threshold.store(Db::new(6.0));
    let peak = steady_peak(node, OWN, InputBlock::new(480, CENTRE, Source::Silence));
    assert_near(peak, 1.0, 0.01, "no cut under the threshold");
}

#[test]
fn an_upward_band_under_the_threshold_is_lifted_by_the_depth_under_it_times_one_less_the_inverse_ratio()
 {
    // The level of 0 dB is 10 dB under a threshold of +10 dB: at 2:1 the band is lifted by 5 dB.
    let (node, controls) = band::<f64>(Key::Own, DynamicMode::Upward);
    controls.threshold.store(Db::new(10.0));
    controls.ratio.store(CompressionRatio::new(2.0).unwrap());
    let peak = steady_peak(node, OWN, InputBlock::new(480, CENTRE, Source::Silence));
    assert_near(
        peak,
        amplitude(5.0),
        0.01 * amplitude(5.0),
        "a lift of 5 dB",
    );
}

#[test]
fn a_level_far_from_the_band_does_not_move_it() {
    // A sine of 0 dB at 12 kHz is about 45 dB down in the band-pass at 1 kHz, under the threshold of
    // -20 dB: the band is not cut, and the sine is far from the bell.
    let peak = steady_peak(
        band::<f64>(Key::Own, DynamicMode::Downward).0,
        OWN,
        InputBlock::new(480, FAR, Source::Silence),
    );
    assert_near(peak, 1.0, 0.01, "a sine far from the band");
}

#[test]
fn the_key_decides_the_cut_and_the_signal_is_cut() {
    // The signal is the sine at the centre, 0 dB. A key of the same sine cuts it by 15 dB; a silent key
    // and a key far from the band do not.
    let step = |key| InputBlock::new(480, CENTRE, Source::Silence).with_signal(1, key);
    let cut = steady_peak(
        band::<f64>(Key::SideChain, DynamicMode::Downward).0,
        SIDE_CHAIN,
        step(CENTRE),
    );
    assert_near(
        cut,
        amplitude(-15.0),
        0.01 * amplitude(-15.0),
        "a keyed cut",
    );
    for key in [Source::Silence, FAR] {
        let peak = steady_peak(
            band::<f64>(Key::SideChain, DynamicMode::Downward).0,
            SIDE_CHAIN,
            step(key),
        );
        assert_near(peak, 1.0, 0.01, "a key that does not cut");
    }
}

#[test]
fn a_centre_input_of_plus_one_octave_moves_the_band_to_the_signal() {
    // A band at 500 Hz is not moved by the sine at 1 kHz as far as one at 1 kHz is; with an input of
    // +1 octave it is the band at 1 kHz.
    let (node, controls) = band::<f64>(Key::Own, DynamicMode::Downward);
    controls.centre.store(Hz::new(500.0));
    let step = InputBlock::new(480, CENTRE, Source::Silence).with_control(0, Source::Constant(1.0));
    let peak = steady_peak(node, OWN, step);
    assert_near(
        peak,
        amplitude(-15.0),
        0.01 * amplitude(-15.0),
        "the band at 1 kHz",
    );
}

#[test]
fn a_threshold_input_of_plus_twenty_db_lifts_the_threshold_over_the_level() {
    let step =
        InputBlock::new(480, CENTRE, Source::Silence).with_control(2, Source::Constant(20.0));
    let peak = steady_peak(band::<f64>(Key::Own, DynamicMode::Downward).0, OWN, step);
    assert_near(peak, 1.0, 0.01, "a threshold of 0 dB");
}

#[test]
fn a_ratio_input_of_plus_one_octave_doubles_the_ratio() {
    // 8:1 cuts by 20 (1 - 1/8) = 17.5 dB, under the range of 24 dB.
    let step = InputBlock::new(480, CENTRE, Source::Silence).with_control(3, Source::Constant(1.0));
    let peak = steady_peak(band::<f64>(Key::Own, DynamicMode::Downward).0, OWN, step);
    assert_near(
        peak,
        amplitude(-17.5),
        0.01 * amplitude(-17.5),
        "a cut of 17.5 dB",
    );
}

#[test]
fn a_range_input_of_minus_fifteen_db_cuts_the_range_to_nine() {
    let step =
        InputBlock::new(480, CENTRE, Source::Silence).with_control(6, Source::Constant(-15.0));
    let peak = steady_peak(band::<f64>(Key::Own, DynamicMode::Downward).0, OWN, step);
    assert_near(
        peak,
        amplitude(-9.0),
        0.01 * amplitude(-9.0),
        "a range of 9 dB",
    );
}

#[test]
fn the_ports_are_the_signal_the_key_the_control_inputs_then_the_output() {
    for (key, signals) in [(Key::Own, 1), (Key::SideChain, 2)] {
        let (mut node, _) = DynamicEq::<f32>::new(ChannelMap::STEREO, key, DynamicMode::Downward);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
        let mut want = vec![ChannelMap::MONO; signals + 7];
        want[..signals].fill(ChannelMap::STEREO);
        assert_eq!(maps, want);
        assert_eq!(declaration.audio_outputs().len(), 1);
        assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
    }
}

/// The sound of `script`, then `silent` blocks of silence on every input.
fn script(loud: usize, silent: usize, key: Source, control: Source) -> Vec<InputBlock> {
    let mut script =
        vec![InputBlock::new(BLOCK, CENTRE, Source::Silence).with_signal(1, CENTRE); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control)
            .with_signal(1, key);
        silent
    ]);
    script
}

/// The dsp controls of [`band`] in `mode`.
fn dsp_controls(mode: DynamicMode) -> DspControls {
    DspControls {
        mode,
        threshold: Db::new(-20.0),
        ratio: Some(CompressionRatio::new(4.0).unwrap()),
        times: tutti_units::Ballistics::new(Seconds::new(0.002), Seconds::new(0.002)).unwrap(),
        range: Db::new(24.0),
        ..DspControls::default()
    }
}

/// The dsp equalizer with the controls of [`band`] in `mode`, at its aim.
fn dsp_band(mode: DynamicMode) -> Dsp<f64> {
    let mut eq = Dsp::<f64>::new(
        ChannelCount::MONO,
        tutti_units::SampleRate::HZ_48000,
        Samples::new(16),
    )
    .unwrap();
    eq.retarget(&dsp_controls(mode)).unwrap();
    eq.jump_to_target();
    eq
}

/// The blocks of 64 frames the dsp equalizer's tail to 120 dB takes with the controls of `band`.
fn tail_blocks(mode: DynamicMode) -> usize {
    let eq = dsp_band(mode);
    match eq.tail(Db::new(-120.0)) {
        tutti_units::Tail::Finite(frames) => frames.get().div_ceil(BLOCK),
        other => panic!("the tail is {other:?}"),
    }
}

/// The silent blocks of 64 frames after `loud` blocks of the centre's sine until the dsp band of
/// `mode` states a tail.
fn arrival_blocks(mode: DynamicMode, loud: usize) -> usize {
    let mut eq = dsp_band(mode);
    let mut output = [0.0; BLOCK];
    for block in 0..loud + 2_000 {
        let input: [f64; BLOCK] = core::array::from_fn(|n| {
            let frame = (block * BLOCK + n) as f64;
            if block < loud {
                (std::f64::consts::TAU * (1_000.0 / 48_000.0) * frame).sin()
            } else {
                0.0
            }
        });
        let key = Planes::new(&input, ChannelCount::MONO).unwrap();
        let zeros = [0.0; BLOCK];
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[..],
        };
        let signals = DynamicEqSignals {
            centre: still,
            q: still,
            threshold: still,
            attack: still,
            release: still,
            range: still,
        };
        eq.process(
            signals,
            key,
            &mut Block::new(
                key,
                PlanesMut::new(&mut output, ChannelCount::MONO).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        if block >= loud && eq.tail(Db::new(-120.0)) != tutti_units::Tail::Unknown {
            return block - loud + 1;
        }
    }
    panic!("the band states no tail");
}

#[test]
fn the_band_is_skipped_once_the_dsp_tail_has_run_out() {
    let silent = 600;
    let (node, _) = band::<f64>(Key::Own, DynamicMode::Downward);
    let (skipped, reported) = idle_of(
        node,
        OWN,
        &script(8, silent, Source::Silence, Source::Silence),
    );
    let arrived = arrival_blocks(DynamicMode::Downward, 8);
    let tail = tail_blocks(DynamicMode::Downward);
    assert!(
        arrived + tail < silent,
        "the band arrives after {arrived} blocks, the tail is {tail}"
    );
    assert_eq!(reported, 1, "one call reports");
    assert_eq!(skipped, silent - arrived - tail);
}

#[test]
fn a_band_that_comes_to_rest_inside_the_first_silent_block_counts_from_the_block_after_it() {
    // In blocks of 8192 frames the dsp band comes to rest and states its figure inside the first
    // silent block, which is longer than the figure. The bell still moved in that block, so it is
    // not counted: the second silent block reports.
    let (silent, block) = (20, 8_192);
    let arrived = arrival_blocks(DynamicMode::Downward, block / BLOCK) * BLOCK;
    let tail = tail_blocks(DynamicMode::Downward) * BLOCK;
    assert!(
        arrived < block && tail < block,
        "the band arrives after {arrived} frames, the tail is {tail}"
    );
    let mut script = vec![InputBlock::new(block, CENTRE, Source::Silence); 1];
    script.extend(vec![
        InputBlock::new(block, Source::Silence, Source::Silence);
        silent
    ]);
    let (node, _) = band::<f64>(Key::Own, DynamicMode::Downward);
    let config = RenderConfig::new(
        tutti_units::SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(block)).unwrap(),
        RenderMode::Realtime,
    );
    let seen = render_honouring_idle(Instance::new(node), OWN, config, &script);
    assert_eq!(seen.reported, 1, "one call reports");
    assert_eq!(seen.skipped, silent - 2);
}

#[test]
fn an_upward_band_that_lifts_silence_is_skipped_once_its_detector_has_fallen_to_rest() {
    // The band rests at the lift of silence, which a clear (0 dB) would not leave, so the node
    // reports when the dsp band says it is at rest: once its detector has fallen to the smallest
    // floats of the float, which the renderer's flush-to-zero takes to 0.
    let (node, _) = band::<f32>(Key::Own, DynamicMode::Upward);
    let (skipped, reported) = idle_of(
        node,
        OWN,
        &script(8, 1_500, Source::Silence, Source::Silence),
    );
    assert_eq!(reported, 1, "one call reports");
    assert!(skipped > 500, "{skipped} blocks skipped");
}

#[test]
fn an_upward_band_that_leaves_silence_alone_is_skipped() {
    let (node, controls) = band::<f64>(Key::Own, DynamicMode::Upward);
    controls.ratio.store(CompressionRatio::new(1.0).unwrap());
    let (skipped, reported) = idle_of(node, OWN, &script(8, 300, Source::Silence, Source::Silence));
    assert_eq!(reported, 1);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn the_band_never_reports_idle_while_an_input_has_sound() {
    let (node, _) = band::<f64>(Key::SideChain, DynamicMode::Downward);
    assert_eq!(
        idle_of(
            node,
            SIDE_CHAIN,
            &script(1, 300, Source::Noise(0.1), Source::Silence)
        ),
        (0, 0)
    );
    let (node, _) = band::<f64>(Key::Own, DynamicMode::Downward);
    assert_eq!(
        idle_of(
            node,
            OWN,
            &script(1, 300, Source::Silence, Source::Noise(0.1))
        ),
        (0, 0)
    );
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || {
            let (node, controls) =
                DynamicEq::<f32>::new(ChannelMap::STEREO, Key::Own, DynamicMode::Downward);
            controls.attack.store(Seconds::new(0.002));
            controls.release.store(Seconds::new(0.002));
            Instance::new(node)
        },
        OWN,
        &idle_script(1, 150, 0.5),
    );
    assert!(skipped > 50, "{skipped} blocks skipped");
}

/// A stereo upward band with times of 2 ms: it lifts silence by the range, so it rests away from
/// its clear.
fn lifting<F: Float>() -> Instance<F> {
    let (node, controls) = DynamicEq::<F>::new(ChannelMap::STEREO, Key::Own, DynamicMode::Upward);
    controls.attack.store(Seconds::new(0.002));
    controls.release.store(Seconds::new(0.002));
    Instance::new(node)
}

/// Three bursts of noise, each followed by `silent` blocks of 64 frames of silence: the `f32`
/// detector comes to rest in about 0.6 s and the `f64` one in about 5.6 s at 48 kHz, so 2 500 blocks
/// (3.3 s) cover the first and 5 000 (6.7 s) the second. In blocks of `block` frames the frames of
/// noise and of silence are the same, each rounded up to whole blocks.
fn lifting_script(block: usize, silent: usize) -> Vec<InputBlock> {
    sound_between_silences(
        block,
        1,
        (3 * BLOCK).div_ceil(block),
        (silent * BLOCK).div_ceil(block),
        0.5,
    )
}

#[test]
fn an_upward_band_that_lifts_silence_skips_to_the_bits_of_running_the_silence() {
    for block in [17, 61, BLOCK] {
        let script = lifting_script(block, 2_500);
        let skipped = skipping_equals_running(lifting::<f32>, OWN, &script);
        assert!(
            skipped > 1_000,
            "blocks of {block}: {skipped} blocks skipped"
        );
        let script = lifting_script(block, 5_000);
        let skipped = skipping_equals_running(lifting::<f64>, OWN, &script);
        assert!(skipped > 500, "blocks of {block}: {skipped} blocks skipped");
    }
}

#[test]
fn an_upward_band_that_lifts_silence_passes_the_contracts_honest_idle_to_the_bit() {
    for block in [17, 61, BLOCK] {
        assert!(honest_idle_skips(lifting::<f32>, OWN, &lifting_script(block, 2_500)) > 1_000);
        assert!(honest_idle_skips(lifting::<f64>, OWN, &lifting_script(block, 5_000)) > 500);
    }
}

#[test]
fn a_dynamic_eq_first_called_mid_stream_designs_on_the_graphs_interval() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            || Instance::new(band::<f64>(Key::Own, DynamicMode::Downward).0),
            OWN,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

/// A mono band at 1 kHz over noise, with a threshold of -40 dB and `range` dB of range.
fn working<F: Float>(range: f64) -> Instance<F> {
    let (node, controls) = band::<F>(Key::Own, DynamicMode::Downward);
    controls.threshold.store(Db::new(-40.0));
    controls.range.store(Db::new(range));
    Instance::new(node)
}

#[test]
fn the_centre_and_quality_inputs_act_from_the_next_8th_frame() {
    // A step at frame 1009 is read first at frame 1016, the next multiple of the dsp's stride of 8
    // frames and no multiple of the grid's 16, and a pulse of one frame between two strides is never
    // read.
    let script = [InputBlock::new(2_048, CENTRE, Source::Silence)];
    for control in 0..2 {
        let step = first_frame_acted_on(
            || working::<f64>(24.0),
            OWN,
            &script,
            control,
            Source::Step(1_009),
        );
        let at = step.expect("the step is heard");
        assert!(
            (1_016..1_024).contains(&at),
            "input {control} acts from {at}"
        );
        let pulse = first_frame_acted_on(
            || working::<f64>(24.0),
            OWN,
            &script,
            control,
            Source::Impulse(1_009),
        );
        assert_eq!(pulse, None, "input {control} reads a pulse between strides");
    }
}

#[test]
fn the_threshold_attack_release_and_range_inputs_are_read_at_every_frame() {
    // A pulse of one frame at 1101, between two strides of 8 frames, moves the movement of that
    // frame, and the designs after it see it: the threshold and the range on a sine, whose cut is
    // past a range of 6 dB for the range, the attack on a sine that starts at 996, and the release
    // on a sine that stops at 1000.
    let tone = |signal| [InputBlock::new(2_048, signal, Source::Silence)];
    let stopped = [
        InputBlock::new(1_000, CENTRE, Source::Silence),
        InputBlock::new(1_048, Source::Silence, Source::Silence),
    ];
    let cases: [(usize, &[InputBlock], f64); 4] = [
        (2, &tone(CENTRE), 48.0),
        (4, &tone(Source::Step(996)), 48.0),
        (5, &stopped, 48.0),
        (6, &tone(CENTRE), 6.0),
    ];
    for (control, script, range) in cases {
        let at = first_frame_acted_on(
            || working::<f64>(range),
            OWN,
            script,
            control,
            Source::Impulse(1_101),
        );
        let at = at.unwrap_or_else(|| panic!("input {control} reads no pulse"));
        assert!(at > 1_101, "input {control} acts from {at}");
    }
}

#[test]
fn a_cell_written_on_the_grid_ramps_as_the_dsp_equalizer_retargeted_there_does() {
    // The threshold is written to -40 dB at frame 1024. The dsp equalizer, retargeted at 1024 and
    // run on, moves to it.
    let script = [InputBlock::new(512, CENTRE, Source::Silence); 4];
    let (node, controls) = band::<f64>(Key::Own, DynamicMode::Downward);
    let node = Instance::new(node).with_tweak_at(1_024, move || {
        controls.threshold.store(Db::new(-40.0));
    });
    let written = tutti_nodes_contract::played(node, OWN, &script);
    let mut dsp = dsp_band(DynamicMode::Downward);
    let input: Vec<f64> = (0..2_048).map(|n| CENTRE.sample_at(0, 0, n)).collect();
    let mut output = vec![0.0; 2_048];
    let zeros = vec![0.0; 2_048];
    for (range, threshold) in [(0..1_024, -20.0), (1_024..2_048, -40.0)] {
        dsp.retarget(&DspControls {
            threshold: Db::new(threshold),
            ..dsp_controls(DynamicMode::Downward)
        })
        .unwrap();
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[range.clone()],
        };
        let key = Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap();
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut output[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        dsp.process(
            DynamicEqSignals {
                centre: still,
                q: still,
                threshold: still,
                attack: still,
                release: still,
                range: still,
            },
            key,
            &mut block,
        )
        .unwrap();
    }
    assert_eq!(written, output);
}

#[test]
fn zeros_and_non_finite_values_on_the_band_inputs_give_the_bits_of_the_cells() {
    zero_and_nan_inputs_move_nothing(|| working::<f32>(24.0), OWN, Source::Noise(0.5));
}

#[test]
fn a_driven_band_gives_the_same_bits_at_every_cut() {
    driven_is_the_same_at_every_cut(|| working::<f32>(24.0), OWN);
}

#[test]
fn a_driven_band_skipped_over_the_silences_gives_the_bits_of_the_band_run_through_them() {
    let script = driven_between_silences(OWN, 700);
    let skipped = skipping_equals_running(|| working::<f64>(24.0), OWN, &script);
    assert!(skipped > 100, "{skipped} blocks skipped");
}

/// The loudest sample of the first block of an upward band, first called at frame `at`, after
/// silence from frame `first`, over that of its input, a tone in the band.
fn gain_of_an_upward_band(first: u64, at: u64) -> f32 {
    let tone: Vec<f32> = (0..BLOCK)
        .map(|n| 0.001 * (std::f32::consts::TAU * n as f32 / 48.0).sin())
        .collect();
    let (mut node, controls) = band::<f32>(Key::Own, DynamicMode::Upward);
    // Slow enough that a band starting at 0 dB has hardly moved within its first block.
    controls.attack.store(Seconds::new(1.0));
    let block = block_after_silence::<8>(&mut node, first, at, &tone);
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |p, y| p.max(y.abs()));
    peak(&block) / peak(&tone)
}

#[test]
fn an_upward_band_there_from_frame_0_is_not_lifted_at_once() {
    let gain = gain_of_an_upward_band(0, 0);
    assert!(gain < 1.5, "lifted from the first frame: {gain}");
}

#[test]
fn an_upward_band_added_late_is_not_lifted_at_once() {
    let added = gain_of_an_upward_band(48_000, 48_000);
    assert!(added < 1.5, "added with its lift: {added}");
    let silent = gain_of_an_upward_band(0, 48_000);
    assert!(silent > 2.0, "no lift after silence: {silent}");
}
