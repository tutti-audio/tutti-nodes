//! The control inputs: an offset in the control's own unit, added to the cell every 8 frames. The
//! dsp's state-variable recursion over its own designs is the oracle of where an input acts.

use crate::support::{RATE, SHAPE, filter, samples, script};
use tutti_buffers::ChannelMap;
use tutti_buffers::{Block, ChannelCount, Planes, PlanesMut};
use tutti_dsp_section::{Filter, Svf as Design, SvfCoefficients, SvfState};
use tutti_graph_contract::{InputBlock, Instance, Source, idle_is_honest};
use tutti_graph_controls::control_label;
use tutti_graph_node::testing::{NodeRig, prepare_alone};
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_contract::played;
use tutti_nodes_contract::rendered_every_block;
use tutti_nodes_contract::{amplitude, assert_near, assert_same_bits};
use tutti_nodes_filter::{MIN_CUTOFF, Response, Svf};
use tutti_param::Controls;
use tutti_units::{Frame, Hz, Q, SampleRate, Samples};

const BUTTERWORTH: f64 = std::f64::consts::FRAC_1_SQRT_2;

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
    let step = InputBlock::new(480, signal, Source::Silence)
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
    assert_near(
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
    assert_near(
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
    assert_near(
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
    assert_near(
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
    assert_near(
        amplitude(&out, cycles, 4_800) / Design::<f64>::MAX_Q.get(),
        1.0,
        1e-3,
        "gain at the cutoff over the highest resonance",
    );
}

/// The gain at `hz` of a Butterworth low-pass of cutoff `cutoff`: the analog prototype at the
/// bilinear transform's warped frequency.
fn butterworth_low_pass(cutoff: f64, hz: f64) -> f64 {
    let warp = |f: f64| (std::f64::consts::PI * f / RATE).tan();
    let w = warp(hz) / warp(cutoff);
    1.0 / ((1.0 - w * w).powi(2) + (w / BUTTERWORTH).powi(2)).sqrt()
}

#[test]
fn a_cutoff_cell_below_the_lowest_reads_as_20_hz() {
    let cycles = MIN_CUTOFF.get() / RATE;
    let out = modulated(
        1.0,
        BUTTERWORTH,
        Source::Silence,
        Source::Silence,
        Source::Sine(cycles),
        48,
    );
    assert_near(
        amplitude(&out, cycles, 4_800),
        BUTTERWORTH,
        1e-6,
        "gain at the lowest cutoff",
    );
}

#[test]
fn a_cutoff_input_reaches_below_the_cells_floor_down_to_the_dsps_1_hz() {
    // Twenty octaves under 1 kHz is under the dsp's lowest cutoff, 1 Hz, whose low-pass has
    // about 1/400 of the gain at 20 Hz. Its ring takes some 11 000 frames a time constant.
    let cycles = MIN_CUTOFF.get() / RATE;
    let out = modulated(
        1_000.0,
        BUTTERWORTH,
        Source::Constant(-20.0),
        Source::Silence,
        Source::Sine(cycles),
        500,
    );
    assert_near(
        amplitude(&out, cycles, 4_800),
        butterworth_low_pass(1.0, MIN_CUTOFF.get()),
        1e-7,
        "gain at 20 Hz",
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
    assert_near(amplitude(&out, cycles, 4_800), want, 1e-6, "gain at 10 kHz");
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
    for bad in [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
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

/// The dsp's low-pass at `cutoff` and `q`.
fn low_pass(cutoff: f64, q: f64) -> SvfCoefficients<f64> {
    SvfCoefficients::from(
        Design::<f64>::lowpass(Hz::new(cutoff), Q::new(q).unwrap(), SampleRate::HZ_48000).unwrap(),
    )
}

/// `signal` through the state-variable recursion, at the coefficients `coefficients_for` gives each frame.
fn recursion(
    signal: Source,
    frames: usize,
    coefficients_for: impl Fn(usize) -> SvfCoefficients<f64>,
) -> Vec<f64> {
    let mut state = SvfState::default();
    (0..frames)
        .map(|n| coefficients_for(n).tick(&mut state, signal.sample_at(0, 0, n as u64)))
        .collect()
}

#[test]
fn a_cell_written_inside_a_stretch_is_ramped_to_from_the_next_grid_point() {
    // The cutoff cell is written at frame 40, inside the stretch 32..48: the filter moves to 2 kHz
    // from frame 48, over the dsp filter's 16 frames.
    let signal = Source::Noise(0.5);
    let (node, controls) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
    let instance = Instance::new(node).with_tweak_at(40, move || {
        controls.cutoff.store(Hz::new(2_000.0));
    });
    let got = played(
        instance,
        SHAPE,
        &[InputBlock::new(64, signal, Source::Silence)],
    );

    let mut bare = Filter::new(
        ChannelCount::MONO,
        low_pass(1_000.0, BUTTERWORTH),
        Samples::new(16),
    );
    let input: Vec<f64> = (0..64).map(|n| signal.sample_at(0, 0, n)).collect();
    let mut want = vec![0.0; 64];
    for (range, hz) in [(0..48, 1_000.0), (48..64, 2_000.0)] {
        bare.retarget(low_pass(hz, BUTTERWORTH));
        let mut block = Block::new(
            Planes::new(&input[range.clone()], ChannelCount::MONO).unwrap(),
            PlanesMut::new(&mut want[range], ChannelCount::MONO).unwrap(),
        )
        .unwrap();
        bare.process(&mut block).unwrap();
    }
    assert_same_bits(&got, &want, "the cell write");
}

#[test]
fn audio_rate_inputs_are_read_at_every_eighth_frame_and_apply_up_to_the_next() {
    // Noise on both inputs: the coefficients of a frame are the design at what the inputs read at
    // the last multiple of 8.
    let (signal, cutoff, q) = (Source::Noise(0.5), Source::Noise(2.0), Source::Noise(0.5));
    let got = modulated(1_000.0, 2.0, cutoff, q, signal, 2);
    let want = recursion(signal, 960, |n| {
        let at = (n - n % 8) as u64;
        low_pass(
            1_000.0 * cutoff.sample_at(1, 0, at).exp2(),
            2.0 + q.sample_at(2, 0, at),
        )
    });
    for (n, (a, b)) in got.iter().zip(&want).enumerate() {
        assert_near(*a, *b, 1e-12, &format!("frame {n}"));
    }
}

#[test]
fn a_step_on_an_input_acts_at_the_next_multiple_of_8() {
    for input in 0..2 {
        let stepped = |at: u64| {
            let (node, _) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
            let step = InputBlock::new(64, Source::Noise(0.5), Source::Silence)
                .with_control(input, Source::Step(at));
            samples(node, &[step])
        };
        let (at_40, at_48) = (stepped(40), stepped(48));
        let first = at_40
            .iter()
            .zip(&at_48)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(first, Some(40), "input {input}");
        for at in 41..48 {
            assert_same_bits(
                &stepped(at),
                &at_48,
                &format!("input {input}, step at {at}"),
            );
        }
    }
}

#[test]
fn a_cell_written_under_a_wired_input_still_ramps() {
    // An input of one octave stays on while the cutoff cell is written from 1 kHz to 2 kHz at
    // frame 640: the cell goes there in a straight line over 16 frames, each designed an octave up.
    let signal = Source::Noise(0.5);
    let (node, controls) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
    let instance = Instance::new(node).with_tweak_at(640, move || {
        controls.cutoff.store(Hz::new(2_000.0));
    });
    let step = InputBlock::new(64, signal, Source::Silence).with_control(0, Source::Constant(1.0));
    let got = played(instance, SHAPE, &vec![step; 12]);
    let want = recursion(signal, 768, |n| {
        let k = (n as f64 - 639.0).clamp(0.0, 16.0);
        low_pass(2.0 * (1_000.0 + 1_000.0 * k / 16.0), BUTTERWORTH)
    });
    for (n, (a, b)) in got.iter().zip(&want).enumerate() {
        assert_near(*a, *b, 1e-12, &format!("frame {n}"));
    }
}

#[test]
fn audio_rate_inputs_give_the_same_bits_in_blocks_of_1_17_64_and_512_frames() {
    let play = |block: usize| {
        let (node, _) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Silence)
            .with_control(0, Source::Noise(2.0))
            .with_control(1, Source::Noise(0.3));
        samples(node, &vec![step; 8_704 / block])
    };
    let whole = play(512);
    for block in [1, 17, 64] {
        assert_same_bits(&play(block), &whole, &format!("blocks of {block} frames"));
    }
}

#[test]
fn a_filter_skipped_between_audio_rate_inputs_gives_the_bits_of_one_that_runs_the_silence() {
    // Blocks of 61 frames, so that what is skipped is no whole number of strides of 8: a filter
    // that did not count the skipped frames would read its inputs at other frames than the graph's.
    let wired = InputBlock::new(61, Source::Noise(0.5), Source::Silence)
        .with_control(0, Source::Noise(2.0))
        .with_control(1, Source::Noise(0.3));
    for silent in [200, 201, 202, 203] {
        let mut script = vec![wired; 3];
        script.extend(vec![
            InputBlock::new(61, Source::Silence, Source::Silence);
            silent
        ]);
        script.extend(vec![wired; 3]);
        let summary = idle_is_honest(
            || Instance::new(filter::<f64>(Response::LowPass, 1_000.0, 2.0).0),
            SHAPE,
            RenderConfig::default(),
            &script,
        )
        .unwrap();
        assert!(summary.skipped > 100, "{} blocks skipped", summary.skipped);
    }
}

#[test]
fn a_filter_first_called_inside_the_graphs_stream_reads_its_inputs_at_the_graphs_multiples_of_8() {
    // The first call is at output frame 3: the inputs are read at frames 8, 16 and so on of the
    // graph, and the frames before the first of them are not moved.
    let (mut node, _) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let ports: Vec<_> = rig
        .declaration()
        .audio_inputs()
        .iter()
        .map(|(port, _)| port)
        .collect();
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let (signal, cutoff) = (Source::Noise(0.5), Source::Noise(2.0));
    for n in 0..61 {
        let frame = 3 + n as u64;
        rig.audio_input_mut(ports[0]).plane_mut(0)[n] = signal.sample_at(0, 0, frame);
        rig.audio_input_mut(ports[1]).plane_mut(0)[n] = cutoff.sample_at(1, 0, frame);
    }
    rig.silence_audio_input(ports[2]);
    let output = OutputFrame::new(
        Frame::new(3),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(61), output).unwrap();
    let got = rig.audio_output(out).plane(0).to_vec();

    let mut state = SvfState::default();
    for (n, y) in got.iter().enumerate() {
        let frame = 3 + n as u64;
        let at = frame - frame % 8;
        let octaves = if at < 3 {
            0.0
        } else {
            cutoff.sample_at(1, 0, at)
        };
        let want = low_pass(1_000.0 * octaves.exp2(), BUTTERWORTH)
            .tick(&mut state, signal.sample_at(0, 0, frame));
        assert_near(*y, want, 1e-12, &format!("frame {frame}"));
    }
}

#[test]
fn the_ports_are_the_signal_then_the_cutoff_input_then_the_resonance_input() {
    let (mut node, _) = Svf::<f32>::new(
        ChannelMap::STEREO,
        Response::LowPass,
        Hz::new(1_000.0),
        Q::BUTTERWORTH,
    );
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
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
    let cycles = 2_000.0 / RATE;
    let (node, controls) = filter::<f64>(Response::LowPass, 1_000.0, BUTTERWORTH);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.cutoff.store(Hz::new(2_000.0));
        }
    });
    let out: Vec<f64> = rendered_every_block(
        instance,
        SHAPE,
        RenderConfig::default(),
        &script(48, 480, Source::Sine(cycles), Source::Silence),
    )
    .into_iter()
    .flatten()
    .collect();
    // 2 kHz is the cutoff of the filter the cell moved to, not of the one it was built as.
    assert_near(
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
        let step = InputBlock::new(block, Source::Noise(0.5), Source::Noise(0.3));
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

/// Code that does not know the node finds the input of a parameter from the lists of both.
#[test]
fn each_listed_parameter_names_its_control_input() {
    let (mut node, controls) = Svf::<f32>::new(
        ChannelMap::STEREO,
        Response::LowPass,
        Hz::new(1_000.0),
        Q::BUTTERWORTH,
    );
    let rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).unwrap();
    let declaration = rig.declaration();
    let [_signal, cutoff, resonance] = declaration.audio_inputs().indices().unwrap();
    let params = controls.params();
    let inputs = params.iter().map(|param| {
        let label = control_label(param.cell());
        (param.name(), declaration.find_audio_input(label))
    });
    assert_eq!(
        inputs.collect::<Vec<_>>(),
        [
            ("cutoff", Some(cutoff)),
            ("resonance", Some(resonance)),
            ("response", None)
        ]
    );
}
