//! The control inputs: an offset in the control's own unit, read at every frame.

use crate::support::{RATE, oscillator, play, play_plain};
use tutti_graph_contract::Source;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::assert_near;
use tutti_nodes_contract::rendered_every_block;
use tutti_nodes_oscillator::{MAX_AMPLITUDE, OscillatorWave};

#[test]
fn a_frequency_input_of_plus_one_octave_doubles_the_frequency() {
    for wave in crate::support::WAVES {
        let (moved, _) = oscillator::<f64>(wave, 500.0, 0.5);
        let (doubled, _) = oscillator::<f64>(wave, 1_000.0, 0.5);
        let moved = play(moved, 4, 480, Source::Constant(1.0), Source::Silence);
        let doubled = play_plain(doubled, 4 * 480);
        assert_eq!(
            moved.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            doubled.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "{wave:?}",
        );
    }
}

#[test]
fn a_frequency_input_of_minus_one_octave_halves_the_frequency_to_a_period_of_96_frames() {
    let (node, _) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 1.0);
    let out = play(node, 4, 480, Source::Constant(-1.0), Source::Silence);
    for n in 0..480 {
        assert_near(
            out[n + 96],
            out[n],
            1e-12,
            &format!("frame {n} one period on"),
        );
    }
    assert_near(out[24], 1.0, 1e-12, "the peak, a quarter of 96 frames on");
}

#[test]
fn the_frequency_input_is_read_at_every_frame_and_the_phase_integrates_it() {
    // The input steps from 0 to +1 octave at frame 100, in the middle of the first block: the
    // phase is 500 Hz for 100 frames, then 1 kHz.
    let (node, _) = oscillator::<f64>(OscillatorWave::Sine, 500.0, 1.0);
    let out = play(node, 2, 480, Source::Step(100), Source::Silence);
    for (n, y) in out.iter().enumerate() {
        let cycles = if n <= 100 {
            500.0 * n as f64 / RATE
        } else {
            500.0 * 100.0 / RATE + 1_000.0 * (n - 100) as f64 / RATE
        };
        assert_near(
            *y,
            (std::f64::consts::TAU * cycles).sin(),
            1e-9,
            &format!("frame {n}"),
        );
    }
}

#[test]
fn an_amplitude_input_of_plus_20_db_multiplies_the_amplitude_by_ten() {
    let (node, _) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.5);
    let out = play(node, 1, 480, Source::Silence, Source::Constant(20.0));
    assert_near(out[12], 5.0, 1e-9, "the peak");
}

#[test]
fn an_amplitude_input_of_minus_20_db_divides_the_amplitude_by_ten() {
    let (node, _) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.5);
    let out = play(node, 1, 480, Source::Silence, Source::Constant(-20.0));
    assert_near(out[12], 0.05, 1e-12, "the peak");
}

#[test]
fn an_amplitude_input_is_read_at_every_frame() {
    // The input steps from 0 to +1 dB at frame 100. The sine peaks at frames 12 + 48k.
    let (node, _) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 0.5);
    let out = play(node, 1, 480, Source::Silence, Source::Step(100));
    assert_near(
        out[60],
        0.5 * (std::f64::consts::TAU * 60.0 / 48.0).sin(),
        1e-9,
        "before the step",
    );
    let plus_one_db = 10.0_f64.powf(1.0 / 20.0);
    assert_near(out[108], 0.5 * plus_one_db, 1e-9, "after the step");
}

#[test]
fn a_nan_or_infinite_control_input_moves_nothing() {
    let (node, _) = oscillator::<f64>(OscillatorWave::Saw, 1_000.0, 0.5);
    let plain = play_plain(node, 960);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let (node, _) = oscillator::<f64>(OscillatorWave::Saw, 1_000.0, 0.5);
        let bent = play(node, 2, 480, Source::Constant(bad), Source::Constant(bad));
        assert_eq!(
            plain.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            bent.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "{bad}",
        );
    }
}

#[test]
fn an_amplitude_past_the_largest_reads_as_the_largest_and_stays_finite_at_f32() {
    // Once with the control inputs unwired (read once per block) and once with zeros on them
    // (read at every frame).
    for unwired in [true, false] {
        let (node, controls) = oscillator::<f32>(OscillatorWave::Sine, 1_000.0, 1.0);
        controls.amplitude.store(tutti_units::Amplitude::MAX);
        let out = if unwired {
            play_plain(node, 256)
        } else {
            play(node, 1, 256, Source::Silence, Source::Silence)
        };
        assert!(out.iter().all(|y| y.is_finite()), "unwired {unwired}");
        assert_near(
            out[12],
            MAX_AMPLITUDE,
            1.0,
            &format!("the peak, unwired {unwired}"),
        );
    }
}

#[test]
fn the_ports_are_the_frequency_input_then_the_amplitude_input_then_the_output() {
    use tutti_buffers::ChannelMap;
    use tutti_graph_node::RenderConfig;
    let (mut node, _) = oscillator::<f32>(OscillatorWave::Sine, 440.0, 0.5);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::MONO, ChannelMap::MONO]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::MONO]);
    assert!(declaration.audio_in_places().is_empty());
}

#[test]
fn a_write_to_the_frequency_cell_after_prepare_moves_the_pitch_from_the_next_block() {
    use crate::support::SHAPE;
    use tutti_graph_contract::{InputBlock, Instance};
    use tutti_graph_node::RenderConfig;
    use tutti_units::Hz;
    let (node, controls) = oscillator::<f64>(OscillatorWave::Sine, 1_000.0, 1.0);
    let instance = Instance::new(node).with_tweak(move |block| {
        if block == 1 {
            controls.frequency.store(Hz::new(2_000.0));
        }
    });
    let script = vec![InputBlock::new(240, Source::Silence, Source::Silence); 2];
    let blocks = rendered_every_block(instance, SHAPE, RenderConfig::default(), &script);
    // 1 kHz repeats every 48 frames; 2 kHz every 24.
    for n in 0..48 {
        assert_near(blocks[0][n + 48], blocks[0][n], 1e-9, "1 kHz");
    }
    for n in 0..48 {
        assert_near(blocks[1][n + 24], blocks[1][n], 1e-9, "2 kHz");
    }
}

#[test]
fn an_amplitude_input_cannot_take_the_gain_past_the_largest() {
    // 1e5 at +40 dB is 1e7, past the largest amplitude of 1e6.
    let (node, _) = oscillator::<f32>(OscillatorWave::Sine, 1_000.0, 1.0e5);
    let out = play(node, 1, 256, Source::Silence, Source::Constant(40.0));
    assert_near(out[12], MAX_AMPLITUDE, 1.0, "the peak");
}
