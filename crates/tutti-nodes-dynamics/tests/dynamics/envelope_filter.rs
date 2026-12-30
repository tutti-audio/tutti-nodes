//! The envelope filter: the response at the cutoff the level sets, the control inputs and idle.

use crate::support::skipped_and_running;
use crate::support::{
    BLOCK, assert_near, assert_widths_agree, blocks, driven_between_silences_in,
    driven_is_the_same_at_every_cut, every_check, first_frame_acted_on, honest_idle_skips, idle_of,
    idle_script, played_unwired, skipping_equals_running, zero_and_nan_inputs_move_nothing,
};
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_dynamics::{
    EnvelopeFilter as Dsp, EnvelopeFilterControls as DspControls, EnvelopeFilterSignals,
};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source, first_call_equals_silence_before};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_dynamics::{EnvelopeFilter, EnvelopeFilterControls, FilterResponse};
use tutti_units::{Ballistics, Db, Hz, Q, SampleRate, Samples, Seconds, Semitones, Tail};

const SHAPE: Shape = Shape::new(1, 5);

/// A sine of amplitude 1 at 1 kHz at the rate of the tests.
const KILOHERTZ: Source = Source::Sine(1_000.0 / 48_000.0);

/// A sine of amplitude 1 at 2 kHz.
const TWO_KILOHERTZ: Source = Source::Sine(2_000.0 / 48_000.0);

/// A mono filter of `response` with its base at 1 kHz, no depth, a quality of 2, an attack of 0 and a
/// release of 1 s (which holds the level at the peak of a sine), and its cells.
fn filter<F: Float>(response: FilterResponse) -> (EnvelopeFilter<F>, EnvelopeFilterControls) {
    let (node, controls) = EnvelopeFilter::new(ChannelMap::MONO, response);
    controls.base.store(Hz::new(1_000.0));
    controls.depth.store(Semitones::new(0.0));
    controls.quality.store(Q::new(2.0).unwrap());
    controls.attack.store(Seconds::new(0.0));
    controls.release.store(Seconds::new(1.0));
    (node, controls)
}

fn moving<F: Float>(map: ChannelMap, response: FilterResponse) -> Instance<F> {
    let (node, controls) = EnvelopeFilter::<F>::new(map, response);
    Instance::new(node).with_tweak(move |block| {
        controls.base.store(Hz::new(300.0 * (1 + block % 5) as f64));
        controls
            .depth
            .store(Semitones::new(12.0 * (block % 4) as f64 - 12.0));
        controls
            .quality
            .store(Q::new(0.5 + 0.5 * (block % 3) as f64).unwrap());
        controls
            .attack
            .store(Seconds::new(0.001 * (1 + block % 3) as f64));
        controls
            .release
            .store(Seconds::new(0.001 * (1 + block % 5) as f64));
    })
}

#[test]
fn the_envelope_filter_passes_the_checks_with_every_response() {
    for response in [
        FilterResponse::LowPass,
        FilterResponse::BandPass,
        FilterResponse::HighPass,
    ] {
        every_check::<f32>(|| moving(ChannelMap::MONO, response), SHAPE);
        every_check::<f64>(|| moving(ChannelMap::STEREO, response), SHAPE);
    }
}

#[test]
fn the_two_widths_play_the_same_stream() {
    assert_widths_agree(
        || moving::<f32>(ChannelMap::STEREO, FilterResponse::LowPass),
        || moving::<f64>(ChannelMap::STEREO, FilterResponse::LowPass),
        SHAPE,
        1e-3,
    );
}

/// The peak of the last 480 frames of `node` over 40 blocks of 480 frames of `step`.
fn steady_peak(node: impl Node<f64> + 'static, step: InputBlock) -> f64 {
    let out = played_unwired(node, SHAPE, &blocks(40, step));
    out[out.len() - 480..]
        .iter()
        .fold(0.0, |peak, x: &f64| peak.max(x.abs()))
}

fn sine(source: Source) -> InputBlock {
    InputBlock::new(480, source, Source::Silence)
}

#[test]
fn a_fixed_cutoff_has_the_gain_of_its_response_at_the_cutoff() {
    // A depth of 0 leaves the cutoff at the base, 1 kHz, where a second-order low-pass or high-pass of
    // quality 2 has a gain of 2 and a band-pass of unity gain 1.
    for (response, want) in [
        (FilterResponse::LowPass, 2.0),
        (FilterResponse::HighPass, 2.0),
        (FilterResponse::BandPass, 1.0),
    ] {
        let peak = steady_peak(filter::<f64>(response).0, sine(KILOHERTZ));
        assert_near(
            peak,
            want,
            0.01 * want,
            &format!("{response:?} at the cutoff"),
        );
    }
}

#[test]
fn a_fixed_cutoff_passes_or_stops_a_constant_as_its_response_does() {
    let step = sine(Source::Constant(0.5));
    assert_near(
        steady_peak(filter::<f64>(FilterResponse::LowPass).0, step),
        0.5,
        1e-6,
        "a low-pass at DC",
    );
    for response in [FilterResponse::HighPass, FilterResponse::BandPass] {
        assert_near(
            steady_peak(filter::<f64>(response).0, step),
            0.0,
            1e-6,
            &format!("{response:?} at DC"),
        );
    }
}

#[test]
fn a_full_scale_level_moves_the_cutoff_by_the_depth() {
    // A sine of amplitude 1 holds the level at 1 (an attack of 0 and a release of 1 s): with a depth of
    // 12 semitones the cutoff is at 2 kHz and the low-pass of quality 2 has a gain of 2 on a sine at
    // 2 kHz; with no depth the cutoff is at 1 kHz, an octave under, where the gain is
    // 1 / sqrt((1 - 4)^2 + 4 / 4) = 0.3162.
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(12.0));
    assert_near(
        steady_peak(node, sine(TWO_KILOHERTZ)),
        2.0,
        0.03,
        "the cutoff at 2 kHz",
    );
    let fixed = steady_peak(
        filter::<f64>(FilterResponse::LowPass).0,
        sine(TWO_KILOHERTZ),
    );
    assert_near(fixed, 0.3162, 0.005, "the cutoff at 1 kHz");
}

#[test]
fn a_negative_depth_sweeps_the_cutoff_down() {
    // The cutoff of 1 kHz moves to 500 Hz: a sine at 500 Hz has the low-pass's gain of 2.
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(-12.0));
    let source = Source::Sine(500.0 / 48_000.0);
    assert_near(
        steady_peak(node, sine(source)),
        2.0,
        0.03,
        "the cutoff at 500 Hz",
    );
}

#[test]
fn a_base_input_of_plus_one_octave_doubles_the_cutoff() {
    let step = sine(TWO_KILOHERTZ).with_control(0, Source::Constant(1.0));
    let peak = steady_peak(filter::<f64>(FilterResponse::LowPass).0, step);
    assert_near(peak, 2.0, 0.02, "a cutoff at 2 kHz");
}

#[test]
fn a_depth_input_of_plus_twelve_semitones_adds_an_octave_of_depth() {
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(0.0));
    let step = sine(TWO_KILOHERTZ).with_control(1, Source::Constant(12.0));
    assert_near(
        steady_peak(node, step),
        2.0,
        0.03,
        "a depth of 12 semitones",
    );
}

#[test]
fn a_quality_input_of_plus_one_adds_one_to_the_quality() {
    // The quality 2 with an input of +1 is 3: a band-pass of unity gain at its centre is 1 whatever the
    // quality, but a low-pass at its cutoff has a gain of the quality.
    let step = sine(KILOHERTZ).with_control(2, Source::Constant(1.0));
    let peak = steady_peak(filter::<f64>(FilterResponse::LowPass).0, step);
    assert_near(peak, 3.0, 0.03, "a quality of 3");
}

#[test]
fn a_depth_past_the_largest_reads_as_the_largest() {
    let past = Semitones::new(500.0);
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(past);
    let large = steady_peak(node, sine(KILOHERTZ));
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(120.0));
    assert_eq!(
        large.to_bits(),
        steady_peak(node, sine(KILOHERTZ)).to_bits()
    );
}

#[test]
fn the_ports_are_the_signal_the_control_inputs_then_the_output() {
    let (mut node, _) = EnvelopeFilter::<f32>::new(ChannelMap::STEREO, FilterResponse::LowPass);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    let mut want = vec![ChannelMap::MONO; 6];
    want[0] = ChannelMap::STEREO;
    assert_eq!(maps, want);
    assert_eq!(declaration.audio_outputs().len(), 1);
    assert_eq!(declaration.latency(), tutti_units::Latency::ZERO);
}

/// `loud` blocks of the sine, then `silent` blocks of silence.
fn script(loud: usize, silent: usize, control: Source) -> Vec<InputBlock> {
    let mut script = vec![InputBlock::new(BLOCK, KILOHERTZ, Source::Silence); loud];
    script.extend(vec![
        InputBlock::new(BLOCK, Source::Silence, control);
        silent
    ]);
    script
}

/// The dsp filter at a base of 1 kHz, a quality of 2, an attack of 0 and `depth` and `release`, at
/// its aim.
fn dsp_filter(depth: f64, release: f64) -> Dsp<f64> {
    let mut dsp = Dsp::<f64>::new(
        ChannelCount::MONO,
        SampleRate::HZ_48000,
        FilterResponse::LowPass,
        Samples::new(16),
    )
    .unwrap();
    dsp.retarget(&DspControls {
        base: Hz::new(1_000.0),
        depth: Semitones::new(depth),
        q: Q::new(2.0).unwrap(),
        times: Ballistics::new(Seconds::new(0.0), Seconds::new(release)).unwrap(),
    })
    .unwrap();
    dsp.jump_to_target();
    dsp
}

/// The blocks a tail of the dsp filter takes.
fn tail_blocks(tail: Tail) -> usize {
    match tail {
        Tail::Finite(frames) => frames.get().div_ceil(BLOCK),
        other => panic!("the tail is {other:?}"),
    }
}

#[test]
fn the_filter_is_skipped_once_the_dsp_tail_has_run_out() {
    let silent = 400;
    let (node, _) = filter::<f64>(FilterResponse::LowPass);
    let (skipped, reported) = idle_of(node, SHAPE, &script(8, silent, Source::Silence));
    // A release of 1 s takes 663 000 frames: the filter is not skipped in the silence of the script.
    let tail = tail_blocks(dsp_filter(0.0, 1.0).tail(Db::new(-120.0)));
    assert!(tail > silent, "the tail is {tail} blocks");
    assert_eq!((skipped, reported), (0, 0));
}

#[test]
fn a_short_release_has_a_short_tail_and_the_filter_is_skipped_after_it() {
    // At a depth of 0 the level moves no coefficient, so the dsp states its figure in the first
    // silent block; the count starts at the block after it.
    let silent = 400;
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.release.store(Seconds::new(0.002));
    let (skipped, reported) = idle_of(node, SHAPE, &script(8, silent, Source::Silence));
    let tail = tail_blocks(dsp_filter(0.0, 0.002).tail(Db::new(-120.0)));
    assert!(tail < silent, "the tail is {tail} blocks");
    assert_eq!(reported, 1, "one call reports");
    assert_eq!(skipped, silent - 1 - tail);
}

#[test]
fn the_silence_is_counted_from_the_first_block_that_states_a_tail() {
    // At a depth of two octaves the cutoff falls with the level after the sound, and the dsp states
    // no tail until the level designs the base, bit for bit. The node counts its tail from the end
    // of that block and not from the start of the silence.
    let (silent, loud) = (600, 8);
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(24.0));
    controls.release.store(Seconds::new(0.002));
    let (skipped, reported) = idle_of(node, SHAPE, &script(loud, silent, Source::Silence));

    let mut dsp = dsp_filter(24.0, 0.002);
    let mut arrived = 0;
    let mut output = [0.0; BLOCK];
    for block in 0..loud + silent {
        let input: [f64; BLOCK] = core::array::from_fn(|n| {
            let frame = (block * BLOCK + n) as f64;
            if block < loud {
                (std::f64::consts::TAU * (1_000.0 / 48_000.0) * frame).sin()
            } else {
                0.0
            }
        });
        let zeros = [0.0; BLOCK];
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[..],
        };
        let signals = EnvelopeFilterSignals {
            base: still,
            depth: still,
            q: still,
            attack: still,
            release: still,
        };
        dsp.process(
            signals,
            &mut Block::new(
                Planes::new(&input, ChannelCount::MONO).unwrap(),
                PlanesMut::new(&mut output, ChannelCount::MONO).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        if block >= loud && dsp.tail(Db::new(-120.0)) != Tail::Unknown {
            arrived = block - loud + 1;
            break;
        }
    }
    let tail = tail_blocks(dsp.tail(Db::new(-120.0)));
    assert!(
        arrived > tail,
        "the cutoff arrives after {arrived} blocks, the tail is {tail}"
    );
    assert_eq!(reported, 1, "one call reports");
    assert_eq!(skipped, silent - arrived - tail);
}

#[test]
fn the_filter_never_reports_idle_while_an_input_has_sound() {
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.release.store(Seconds::new(0.002));
    assert_eq!(
        idle_of(node, SHAPE, &script(1, 400, Source::Noise(0.1))),
        (0, 0)
    );
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    controls.release.store(Seconds::new(0.002));
    let loud = vec![InputBlock::new(BLOCK, Source::Noise(0.5), Source::Silence); 400];
    assert_eq!(idle_of(node, SHAPE, &loud), (0, 0));
}

#[test]
fn honouring_the_idle_reports_gives_the_same_bits_as_dropping_them() {
    let skipped = honest_idle_skips(
        || {
            let (node, controls) =
                EnvelopeFilter::<f32>::new(ChannelMap::STEREO, FilterResponse::BandPass);
            controls.attack.store(Seconds::new(0.002));
            controls.release.store(Seconds::new(0.002));
            // The base is written while the filter is skipped, and the filter ramps to the new
            // cutoff over 16 frames in one that is called through the silence.
            Instance::new(node).with_tweak(move |block| {
                if block == 120 {
                    controls.base.store(Hz::new(2_000.0));
                }
            })
        },
        SHAPE,
        &idle_script(1, 150, 0.5),
    );
    assert!(skipped > 50, "{skipped} blocks skipped");
}

#[test]
fn a_shorter_design_written_in_a_silence_is_counted_from_the_write() {
    // At a depth of 0 the filter is a low-pass at its base. At 40 Hz and a quality of 20 it rings
    // for over 100 000 frames. After 20 000 frames of silence the base is written to 500 Hz and the
    // quality to 10, which ring for a few thousand: the frames counted before the write were
    // counted under the 40 Hz design and the filter still holds what it left, so the count starts
    // again, and no report comes with the output above the floor.
    let skipped = honest_idle_skips(
        || {
            let (node, controls) = filter::<f32>(FilterResponse::LowPass);
            controls.base.store(Hz::new(40.0));
            controls.quality.store(Q::new(20.0).unwrap());
            controls.release.store(Seconds::new(0.002));
            Instance::new(node).with_tweak_at(20_000, move || {
                controls.base.store(Hz::new(500.0));
                controls.quality.store(Q::new(10.0).unwrap());
            })
        },
        SHAPE,
        &script(8, 600, Source::Silence),
    );
    assert!(skipped > 100, "{skipped} blocks skipped");
}

/// A filter whose level follows the input: a depth of two octaves, an attack of 10 ms and a release
/// of 10 ms.
fn following<F: Float>() -> Instance<F> {
    let (node, controls) = filter::<F>(FilterResponse::LowPass);
    controls.depth.store(Semitones::new(24.0));
    controls.attack.store(Seconds::new(0.01));
    controls.release.store(Seconds::new(0.01));
    Instance::new(node)
}

#[test]
fn the_base_depth_and_quality_inputs_act_from_the_next_8th_frame() {
    // A step at frame 1009 is read first at frame 1016, the next multiple of the dsp's stride of 8
    // frames and no multiple of the grid's 16, and a pulse of one frame at 1009, between two strides,
    // is never read.
    let script = [InputBlock::new(2_048, KILOHERTZ, Source::Silence)];
    for control in 0..3 {
        let step = first_frame_acted_on(
            following::<f64>,
            SHAPE,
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
            following::<f64>,
            SHAPE,
            &script,
            control,
            Source::Impulse(1_009),
        );
        assert_eq!(pulse, None, "input {control} reads a pulse between strides");
    }
}

#[test]
fn the_attack_and_release_inputs_are_read_at_every_frame() {
    // A pulse of one frame at 1001, between two strides of 8 frames, moves the level of that frame,
    // and the designs after it see it: the attack of a level that rises from silence at 996, the
    // release of a level that falls after an impulse at 996.
    for (control, signal) in [(3, Source::Step(996)), (4, Source::Impulse(996))] {
        let script = [InputBlock::new(2_048, signal, Source::Silence)];
        let at = first_frame_acted_on(
            following::<f64>,
            SHAPE,
            &script,
            control,
            Source::Impulse(1_001),
        );
        let at = at.unwrap_or_else(|| panic!("input {control} reads no pulse"));
        assert!(at > 1_001, "input {control} acts from {at}");
    }
}

#[test]
fn a_cell_written_on_the_grid_ramps_as_the_dsp_filter_retargeted_there_does() {
    // The base is written to 4 kHz at frame 1024. The dsp filter, retargeted at 1024 and run on,
    // ramps to it over its 16-frame design interval.
    let script = [InputBlock::new(512, KILOHERTZ, Source::Silence); 4];
    let (node, controls) = filter::<f64>(FilterResponse::LowPass);
    let node = Instance::new(node).with_tweak_at(1_024, move || {
        controls.base.store(Hz::new(4_000.0));
    });
    let written = tutti_nodes_contract::played(node, SHAPE, &script);
    let mut dsp = dsp_filter(0.0, 1.0);
    let input: Vec<f64> = (0..2_048).map(|n| KILOHERTZ.sample_at(0, 0, n)).collect();
    let mut output = vec![0.0; 2_048];
    let zeros = vec![0.0; 2_048];
    for (range, base) in [(0..1_024, 1_000.0), (1_024..2_048, 4_000.0)] {
        dsp.retarget(&DspControls {
            base: Hz::new(base),
            depth: Semitones::new(0.0),
            q: Q::new(2.0).unwrap(),
            times: Ballistics::new(Seconds::new(0.0), Seconds::new(1.0)).unwrap(),
        })
        .unwrap();
        let still = Modulation {
            law: Offset::Linear,
            frames: &zeros[range.clone()],
        };
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut output[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        dsp.process(
            EnvelopeFilterSignals {
                base: still,
                depth: still,
                q: still,
                attack: still,
                release: still,
            },
            &mut block,
        )
        .unwrap();
    }
    assert_eq!(written, output);
}

#[test]
fn zeros_and_non_finite_values_on_the_control_inputs_give_the_bits_of_the_cells() {
    zero_and_nan_inputs_move_nothing(following::<f32>, SHAPE, Source::Noise(0.5));
}

#[test]
fn driven_inputs_give_the_same_bits_at_every_cut() {
    driven_is_the_same_at_every_cut(following::<f32>, SHAPE);
}

#[test]
fn a_driven_filter_skipped_over_the_silences_gives_the_bits_of_the_filter_run_through_them() {
    for block in [17, 61, BLOCK] {
        let skipped = skipping_equals_running(
            || {
                let (node, controls) =
                    EnvelopeFilter::<f64>::new(ChannelMap::MONO, FilterResponse::LowPass);
                controls.attack.store(Seconds::new(0.002));
                controls.release.store(Seconds::new(0.002));
                Instance::new(node)
            },
            SHAPE,
            &driven_between_silences_in(block, SHAPE, 700),
        );
        assert!(skipped > 100, "blocks of {block}: {skipped} blocks skipped");
    }
}

#[test]
fn honouring_the_reports_of_blocks_of_17_frames_gives_the_bits_of_dropping_them() {
    // 17 is no multiple of the design interval or of the offsets' stride: the filter skipped is
    // moved on by the frames skipped, and the one called through the silence is cleared once, so
    // both design on the same frames.
    let mut script = vec![InputBlock::new(17, KILOHERTZ, Source::Noise(0.3)); 40];
    script.extend(vec![
        InputBlock::new(17, Source::Silence, Source::Silence);
        800
    ]);
    script.extend(vec![InputBlock::new(17, KILOHERTZ, Source::Noise(0.3)); 40]);
    let skipped = honest_idle_skips(
        || {
            let (node, controls) =
                EnvelopeFilter::<f32>::new(ChannelMap::MONO, FilterResponse::LowPass);
            controls.attack.store(Seconds::new(0.002));
            controls.release.store(Seconds::new(0.002));
            Instance::new(node)
        },
        SHAPE,
        &script,
    );
    assert!(skipped > 100, "{skipped} blocks skipped");
}

#[test]
fn a_filter_first_called_late_plays_as_one_called_from_the_start() {
    for first in [3, 1_003] {
        first_call_equals_silence_before(
            following::<f32>,
            SHAPE,
            RenderConfig::default(),
            tutti_units::Frame::new(first),
        )
        .unwrap();
    }
}

/// Resting keeps the 16-sample count, so what follows a silence does not depend on where the
/// blocks fell: the same burst, silence and burst in blocks of five lengths, skipped as the renderer
/// skips, agree to within the 120 dB the node rests at.
#[test]
fn what_follows_a_silence_does_not_depend_on_the_block_length() {
    let (sound, silence) = (38_400, 96_000);
    let run = |block: usize| {
        let step = |source| InputBlock::new(block, source, Source::Silence);
        let mut script = blocks(sound / block, step(KILOHERTZ));
        script.extend(blocks(silence / block, step(Source::Silence)));
        script.extend(blocks(sound / block, step(KILOHERTZ)));
        let make = || {
            let (node, controls) =
                EnvelopeFilter::<f64>::new(ChannelMap::MONO, FilterResponse::LowPass);
            controls.base.store(Hz::new(100.0));
            controls.depth.store(Semitones::new(60.0));
            controls.attack.store(Seconds::new(0.002));
            controls.release.store(Seconds::new(0.001));
            Instance::new(node)
        };
        let (honoured, _, skipped) = skipped_and_running(make, SHAPE, &script);
        assert!(skipped > 0, "blocks of {block}: the node never rested");
        honoured
    };
    let want = run(64);
    for block in [100, 128, 256, 480] {
        let got = run(block);
        let worst = (sound + silence..want.len())
            .map(|n| (got[n] - want[n]).abs())
            .fold(0.0, f64::max);
        assert!(worst < 1e-6, "blocks of {block}: {worst:e}");
    }
}
