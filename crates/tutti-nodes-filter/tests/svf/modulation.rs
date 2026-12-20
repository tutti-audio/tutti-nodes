//! The control inputs: an offset in the control's own unit, added to the cell.

use crate::support::{RATE, SHAPE, amplitude, filter, samples, script};
use tutti_buffers::ChannelMap;
use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
use tutti_dsp_section::{Filter, Svf as Design, SvfCoefficients};
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Source, Step};
use tutti_nodes_filter::{Response, Svf};
use tutti_units::{Hz, Q, SampleRate, Samples};

const BUTTERWORTH: f64 = std::f64::consts::FRAC_1_SQRT_2;

fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

/// The low-pass of cutoff cell `cutoff` and resonance cell `resonance`, with `cutoff_in` and
/// `resonance_in` on its control inputs, over `blocks` blocks of 480 frames of `signal`.
fn modulated(
    cutoff: f64,
    resonance: f64,
    cutoff_in: Source,
    resonance_in: Source,
    signal: Source,
    blocks: usize,
) -> Vec<f64> {
    let (node, _) = filter::<f64>(Response::LowPass, cutoff, resonance);
    let step = Step::new(480, signal, Source::Silence)
        .with_control(0, cutoff_in)
        .with_control(1, resonance_in);
    samples(node, &vec![step; blocks])
}

#[test]
fn a_control_input_of_plus_one_octave_gives_the_response_of_the_cell_at_twice_the_cutoff() {
    let noise = Source::Noise(0.5);
    let moved = modulated(
        1_000.0,
        BUTTERWORTH,
        Source::Constant(1.0),
        Source::Silence,
        noise,
        32,
    );
    let doubled = modulated(
        2_000.0,
        BUTTERWORTH,
        Source::Silence,
        Source::Silence,
        noise,
        32,
    );
    // The two start from different designs; the difference decays with the filter's own poles.
    for (n, (a, b)) in moved.iter().zip(&doubled).enumerate().skip(4_800) {
        assert!((a - b).abs() < 1e-9, "frame {n}: {a} against {b}");
    }
}

#[test]
fn a_control_input_of_plus_one_octave_puts_the_gain_q_at_twice_the_cutoff() {
    let cycles = 2_000.0 / RATE;
    let out = modulated(
        1_000.0,
        BUTTERWORTH,
        Source::Constant(1.0),
        Source::Silence,
        Source::Sine(cycles),
        48,
    );
    near(
        amplitude(&out, cycles, 4_800),
        BUTTERWORTH,
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_control_input_of_minus_one_octave_puts_the_gain_q_at_half_the_cutoff() {
    let cycles = 500.0 / RATE;
    let out = modulated(
        1_000.0,
        BUTTERWORTH,
        Source::Constant(-1.0),
        Source::Silence,
        Source::Sine(cycles),
        48,
    );
    near(
        amplitude(&out, cycles, 4_800),
        BUTTERWORTH,
        1e-6,
        "gain at 500 Hz",
    );
}

#[test]
fn a_resonance_input_adds_to_the_resonance_in_q_itself() {
    // A low-pass has gain Q at its cutoff: a cell of 1 and an input of +1 is a Q of 2.
    let cycles = 1_000.0 / RATE;
    let out = modulated(
        1_000.0,
        1.0,
        Source::Silence,
        Source::Constant(1.0),
        Source::Sine(cycles),
        48,
    );
    near(
        amplitude(&out, cycles, 4_800),
        2.0,
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_resonance_below_the_lowest_reads_as_the_lowest() {
    let cycles = 1_000.0 / RATE;
    let out = modulated(
        1_000.0,
        1.0,
        Source::Silence,
        Source::Constant(-5.0),
        Source::Sine(cycles),
        48,
    );
    near(
        amplitude(&out, cycles, 4_800),
        Design::<f64>::MIN_Q.get(),
        1e-6,
        "gain at the cutoff",
    );
}

#[test]
fn a_resonance_above_the_highest_reads_as_the_highest() {
    // The ring-out of a Q of 1000 takes ~20 time constants of 15 000 frames to come to rest.
    let cycles = 1_000.0 / RATE;
    let blocks = 800;
    let out = modulated(
        1_000.0,
        500.0,
        Source::Silence,
        Source::Constant(1_000.0),
        Source::Sine(cycles),
        blocks,
    );
    near(
        amplitude(&out, cycles, 4_800) / Design::<f64>::MAX_Q.get(),
        1.0,
        1e-3,
        "gain at the cutoff over the highest resonance",
    );
}

#[test]
fn a_cutoff_below_the_lowest_reads_as_the_lowest() {
    // The lowest cutoff is the dsp design's, 1 Hz at every rate: a period of 48 000 frames, too
    // long to measure a gain at, so the figure is that a cell at the lowest moved 20 octaves down
    // plays the bits of the cell alone.
    let lowest = Design::<f64>::cutoff_range(SampleRate::HZ_48000)
        .start()
        .get();
    assert_eq!(lowest, 1.0);
    let play = |input: Source| {
        modulated(
            lowest,
            BUTTERWORTH,
            input,
            Source::Silence,
            Source::Noise(0.5),
            8,
        )
    };
    let (moved, alone) = (play(Source::Constant(-20.0)), play(Source::Silence));
    assert_eq!(
        moved.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        alone.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
    );
}

#[test]
fn a_cutoff_above_the_highest_reads_as_the_highest_not_as_the_last_design_that_worked() {
    // At 10 kHz a low-pass whose cutoff is just under Nyquist passes nearly everything; one left at
    // the cell's 1 kHz would pass a tenth.
    let cycles = 10_000.0 / RATE;
    let out = modulated(
        1_000.0,
        BUTTERWORTH,
        Source::Constant(10.0),
        Source::Silence,
        Source::Sine(cycles),
        48,
    );
    let top = Design::<f64>::MAX_CUTOFF_OF_RATE * RATE;
    let warp =
        (std::f64::consts::PI * 10_000.0 / RATE).tan() / (std::f64::consts::PI * top / RATE).tan();
    let want = 1.0 / ((1.0 - warp * warp).powi(2) + (warp / BUTTERWORTH).powi(2)).sqrt();
    near(amplitude(&out, cycles, 4_800), want, 1e-6, "gain at 10 kHz");
}

#[test]
fn a_cell_outside_the_range_is_clamped_where_the_filter_reads_it() {
    let cycles = 10_000.0 / RATE;
    let (node, _) = filter::<f64>(Response::LowPass, 1.0e12, BUTTERWORTH);
    let out = samples(
        node,
        &script(48, 480, Source::Sine(cycles), Source::Silence),
    );
    assert!(amplitude(&out, cycles, 4_800) > 0.99);
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let noise = Source::Noise(0.5);
    let plain = modulated(1_000.0, 2.0, Source::Silence, Source::Silence, noise, 8);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let bent = modulated(
            1_000.0,
            2.0,
            Source::Constant(bad),
            Source::Constant(bad),
            noise,
            8,
        );
        let at = plain
            .iter()
            .zip(&bent)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(at, None, "{bad}: {:?}", at.map(|i| (plain[i], bent[i])));
    }
}

#[test]
fn the_filter_is_retargeted_every_16_frames_at_the_control_value_of_the_first_frame_of_the_stretch()
{
    // The cutoff input steps from 0 to +1 octave at frame 40, inside the stretch 32..48 whose first
    // frame still reads 0: the filter moves to 2 kHz at frame 48, over the dsp filter's 16 frames.
    let signal = Source::Noise(0.5);
    let step = Step::new(64, signal, Source::Silence).with_control(0, Source::Step(40));
    let (node, _) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
    let got = samples(node, &[step]);

    let rate = SampleRate::HZ_48000;
    let design = |hz: f64| {
        SvfCoefficients::from(
            Design::<f64>::lowpass(Hz::new(hz), Q::new(BUTTERWORTH).unwrap(), rate).unwrap(),
        )
    };
    let mut bare = Filter::new(ChannelCount::MONO, design(1_000.0), Samples::new(16));
    let input: Vec<f64> = (0..64).map(|n| signal.at(0, 0, n)).collect();
    let mut want = vec![0.0; 64];
    for (range, hz) in [(0..48, 1_000.0), (48..64, 2_000.0)] {
        bare.retarget(design(hz));
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        bare.process(&mut block).unwrap();
    }
    assert_eq!(
        got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
        want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
    );
}

#[test]
fn the_ports_are_the_signal_then_the_cutoff_input_then_the_resonance_input() {
    let (mut node, _) = Svf::<f32>::new(
        ChannelMap::STEREO,
        Response::LowPass,
        Hz::new(1_000.0),
        Q::BUTTERWORTH,
    );
    let (declaration, _) = node.prepare(&RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(
        maps,
        [ChannelMap::STEREO, ChannelMap::MONO, ChannelMap::MONO]
    );
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
    assert!(declaration.audio_in_places().is_empty());
    assert_eq!(
        SHAPE.signals + SHAPE.controls,
        declaration.audio_inputs().len()
    );
}

#[test]
fn a_write_to_the_cutoff_cell_after_prepare_moves_the_response_from_the_next_block() {
    use tutti_graph_node::RenderConfig;
    use tutti_nodes_contract::{Instance, render};
    let cycles = 2_000.0 / RATE;
    let (node, controls) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.cutoff.store(Hz::new(2_000.0));
        }
    });
    let out: Vec<f64> = render(
        instance,
        SHAPE,
        RenderConfig::default(),
        &script(48, 480, Source::Sine(cycles), Source::Silence),
    )
    .into_iter()
    .flatten()
    .collect();
    // 2 kHz is the cutoff of the filter the cell moved to, not of the one it was built as.
    near(
        amplitude(&out, cycles, 4_800),
        BUTTERWORTH,
        1e-6,
        "gain at 2 kHz",
    );
}

#[test]
fn a_modulated_output_is_the_same_bits_whatever_the_blocks_are_cut_at() {
    let play = |block: usize| {
        let (node, _) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
        let step = Step::new(block, Source::Noise(0.5), Source::Noise(0.3));
        samples(node, &vec![step; 6_400 / block])
    };
    let whole = play(128);
    for block in [64, 100, 160, 320] {
        let cut = play(block);
        assert!(
            whole
                .iter()
                .zip(&cut)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "blocks of {block} frames"
        );
    }
}
