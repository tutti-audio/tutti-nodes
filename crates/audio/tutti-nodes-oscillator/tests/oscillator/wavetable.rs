//! The wavetable oscillator: the table's samples at stated phases and positions, the high note's
//! aliasing, and the node's ports and control inputs.

use crate::support::{CYCLE, off_the_lines_db, play_shaped, play_unwired, waveform, wavetable};
use std::sync::Arc;
use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::{Shape, Source, assert_near};
use tutti_nodes_oscillator::{Wavetable, WavetableOscillator};
use tutti_units::{Amplitude, Hz, Normalized};

const SHAPE: Shape = Shape {
    signals: 0,
    controls: 3,
};

/// 750 Hz at 48 kHz moves the phase `1 / CYCLE` a frame, a step of one table sample, which is the
/// table's first level alone (its crossfade weight is `log2(1) = 0`).
const ONE_SAMPLE_A_FRAME: f64 = 750.0;

fn node(frequency: f64, amplitude: f64, position: f64) -> WavetableOscillator<f64> {
    WavetableOscillator::new(
        wavetable(),
        Hz::new(frequency),
        Amplitude::new(amplitude).unwrap(),
        Normalized::new(position).unwrap(),
    )
    .0
}

fn assert_reads(out: &[f64], amplitude: f64, position_of: impl Fn(usize) -> f64, what: &str) {
    for (n, y) in out.iter().enumerate() {
        assert_near(
            *y,
            amplitude * position_of(n),
            1e-9,
            &format!("{what}, frame {n}"),
        );
    }
}

#[test]
fn at_one_table_sample_a_frame_the_first_waveform_is_played_sample_for_sample() {
    let out = play_unwired(node(ONE_SAMPLE_A_FRAME, 0.5, 0.0), SHAPE, 4 * CYCLE);
    assert_reads(&out, 0.5, |n| waveform(0, n % CYCLE), "waveform 0");
}

#[test]
fn a_position_of_one_plays_the_last_waveform_and_one_half_plays_the_middle_one() {
    let last = play_unwired(node(ONE_SAMPLE_A_FRAME, 1.0, 1.0), SHAPE, 2 * CYCLE);
    assert_reads(&last, 1.0, |n| waveform(2, n % CYCLE), "waveform 2");
    let middle = play_unwired(node(ONE_SAMPLE_A_FRAME, 1.0, 0.5), SHAPE, 2 * CYCLE);
    assert_reads(&middle, 1.0, |n| waveform(1, n % CYCLE), "waveform 1");
}

#[test]
fn a_position_between_two_waveforms_is_their_linear_blend() {
    // A quarter of the way along three waveforms is halfway from the first to the second; 0.75 is
    // halfway from the second to the third.
    let first = play_unwired(node(ONE_SAMPLE_A_FRAME, 1.0, 0.25), SHAPE, 2 * CYCLE);
    assert_reads(
        &first,
        1.0,
        |n| 0.5 * (waveform(0, n % CYCLE) + waveform(1, n % CYCLE)),
        "0.25",
    );
    let second = play_unwired(node(ONE_SAMPLE_A_FRAME, 1.0, 0.75), SHAPE, 2 * CYCLE);
    assert_reads(
        &second,
        1.0,
        |n| 0.5 * (waveform(1, n % CYCLE) + waveform(2, n % CYCLE)),
        "0.75",
    );
}

#[test]
fn half_the_step_reads_between_the_samples_at_the_dsps_interpolation_bound() {
    // 375 Hz moves the phase half a table sample a frame, so every other frame reads between two
    // samples. The waveform is a unit harmonic 1 and a harmonic 3 of amplitude 0.5, each read
    // within `interpolation_error` times its amplitude, which sum to the bound of the frame.
    let (table, bound) = {
        let table = wavetable::<f64>();
        let bound = table.interpolation_error(1) + 0.5 * table.interpolation_error(3);
        (table, bound)
    };
    let (oscillator_node, _) = WavetableOscillator::new(
        table,
        Hz::new(ONE_SAMPLE_A_FRAME / 2.0),
        Amplitude::new(1.0).unwrap(),
        Normalized::MIN,
    );
    let out = play_unwired(oscillator_node, SHAPE, 2 * CYCLE);
    for (n, y) in out.iter().enumerate() {
        let theta = n as f64 / 2.0;
        // The waveform at the fraction of a sample, from its formula.
        let want = {
            let t = std::f64::consts::TAU * theta / CYCLE as f64;
            t.sin() + 0.5 * (3.0 * t).sin()
        };
        assert_near(*y, want, bound, &format!("frame {n}"));
    }
}

#[test]
fn a_frequency_input_of_plus_one_octave_doubles_the_step_to_one_sample_a_frame() {
    // 375 Hz plus an octave is 750 Hz, a step of one sample.
    let out = play_shaped(
        node(ONE_SAMPLE_A_FRAME / 2.0, 1.0, 0.0),
        SHAPE,
        2,
        CYCLE,
        &[Source::Constant(1.0)],
    );
    assert_reads(&out, 1.0, |n| waveform(0, n % CYCLE), "375 Hz + 1 octave");
}

#[test]
fn a_position_input_of_one_half_plays_the_middle_waveform() {
    let out = play_shaped(
        node(ONE_SAMPLE_A_FRAME, 1.0, 0.0),
        SHAPE,
        2,
        CYCLE,
        &[Source::Silence, Source::Silence, Source::Constant(0.5)],
    );
    assert_reads(&out, 1.0, |n| waveform(1, n % CYCLE), "position 0 + 0.5");
}

#[test]
fn a_position_input_past_the_last_waveform_reads_as_the_last() {
    let out = play_shaped(
        node(ONE_SAMPLE_A_FRAME, 1.0, 0.5),
        SHAPE,
        2,
        CYCLE,
        &[Source::Silence, Source::Silence, Source::Constant(3.0)],
    );
    assert_reads(&out, 1.0, |n| waveform(2, n % CYCLE), "position 0.5 + 3");
}

#[test]
fn an_amplitude_input_of_minus_20_db_divides_the_wavetable_by_ten() {
    let out = play_shaped(
        node(ONE_SAMPLE_A_FRAME, 1.0, 0.0),
        SHAPE,
        1,
        CYCLE,
        &[Source::Silence, Source::Constant(-20.0)],
    );
    assert_reads(&out, 0.1, |n| waveform(0, n), "amplitude -20 dB");
}

/// A naive saw of 2048 samples, a jump at the wrap and all 1023 harmonics, which the table cuts to
/// the harmonics each level keeps.
fn saw_table() -> Arc<Wavetable<f64>> {
    let cycle: Vec<f64> = (0..2_048).map(|n| 2.0 * n as f64 / 2_048.0 - 1.0).collect();
    Arc::new(Wavetable::new(&[&cycle]).unwrap())
}

#[test]
fn a_saw_table_at_7007_8125_hz_has_its_aliases_more_than_120_db_under_its_fundamental() {
    // 299 cycles in 2048 frames, three harmonics below Nyquist, as in the minBLEP figure. The dsp
    // plays the level of the table whose top harmonic stays under Nyquist at this pitch, so no
    // partial of the saw folds back, and what is left off the lines is the arithmetic's.
    let table = saw_table();
    let hz = 48_000.0 * 299.0 / 2_048.0;
    let (oscillator_node, _) = WavetableOscillator::new(
        table,
        Hz::new(hz),
        Amplitude::new(1.0).unwrap(),
        Normalized::MIN,
    );
    let out = play_unwired(oscillator_node, SHAPE, 8 * 2_048);
    let db = off_the_lines_db(&out, 299, 2_048, 3);
    assert!(db < -120.0, "the aliases are at {db} dB");
}

#[test]
fn the_ports_of_a_wavetable_oscillator_are_three_control_inputs_then_the_output() {
    let mut oscillator_node = node(440.0, 0.5, 0.0);
    let (declaration, _) =
        prepare_alone::<f64>(&mut oscillator_node, &RenderConfig::default()).unwrap();
    let inputs: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(inputs, [ChannelMap::MONO; 3]);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::MONO]);
    assert!(declaration.audio_in_places().is_empty());
}
