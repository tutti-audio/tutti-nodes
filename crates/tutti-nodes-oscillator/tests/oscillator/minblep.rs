//! The minBLEP oscillator: the ramp and the levels between the jumps, the jumps' count, the high
//! note's aliasing, and the node's ports and control inputs.

use crate::support::{off_the_lines_db, play, play_plain, table};
use std::sync::Arc;
use tutti_buffers::ChannelMap;
use tutti_graph_contract::Source;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_contract::assert_near;
use tutti_nodes_oscillator::{MinBlepTable, MinBlepWave, Oscillator};
use tutti_units::{Amplitude, Hz};

const RATE: f64 = 48_000.0;

fn node(wave: MinBlepWave, hz: f64, amplitude: f64) -> Oscillator<f64> {
    Oscillator::with_min_blep(
        wave,
        table(),
        Hz::new(hz),
        Amplitude::new(amplitude).unwrap(),
    )
    .0
}

/// The phase in cycles of frame `n` at `hz`.
fn phase(hz: f64, n: usize) -> f64 {
    (hz * n as f64 / RATE).fract()
}

#[test]
fn a_saw_away_from_its_jumps_is_the_ramp_of_the_phase_at_every_frame() {
    let hz = 523.25;
    let out = play_plain(node(MinBlepWave::Saw, hz, 0.7), 4_800);
    let span = table().span() as f64;
    let mut checked = 0;
    for (n, y) in out.iter().enumerate() {
        // The frames after a wrap, while the table's step is still rising, are the correction's.
        if phase(hz, n) * RATE / hz <= span + 1.0 {
            continue;
        }
        assert_near(
            *y,
            0.7 * (2.0 * phase(hz, n) - 1.0),
            1e-9,
            &format!("frame {n}"),
        );
        checked += 1;
    }
    assert!(
        checked > 2_500,
        "only {checked} frames were away from a jump"
    );
}

#[test]
fn a_saw_wraps_once_a_cycle_so_its_rising_zero_crossings_count_the_frequency() {
    // 1234.5 Hz for 48 000 frames: the phase reaches half a cycle on the way up at
    // (k + 1/2) / 1234.5 s, and the last of those inside the second is k = 1233.
    let out = play_plain(node(MinBlepWave::Saw, 1_234.5, 1.0), 48_000);
    let rising = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert_eq!(rising, 1_234);
}

#[test]
fn a_square_is_plus_amplitude_for_half_a_period_then_minus_away_from_its_edges() {
    let hz = 250.0;
    let out = play_plain(node(MinBlepWave::Square, hz, 0.7), 4_800);
    let span = table().span() as f64;
    let period = RATE / hz;
    let mut checked = 0;
    for (n, y) in out.iter().enumerate() {
        // The frames since the last edge, at phase 0 or the half.
        let since = (phase(hz, n) * period) % (period / 2.0);
        if since <= span + 1.0 {
            continue;
        }
        let want = if phase(hz, n) < 0.5 { 0.7 } else { -0.7 };
        assert_near(*y, want, 1e-9, &format!("frame {n}"));
        checked += 1;
    }
    assert!(
        checked > 2_500,
        "only {checked} frames were away from an edge"
    );
}

/// The cycles in 2048 frames of the high note: 7007.8125 Hz at 48 kHz, 299 cycles in 2048 frames.
const CYCLES: usize = 299;
const WINDOW: usize = 2_048;
const HIGH_NOTE: f64 = RATE * CYCLES as f64 / WINDOW as f64;

#[test]
fn a_saw_at_7007_8125_hz_has_its_aliases_more_than_85_db_under_its_fundamental() {
    // Three harmonics lie below Nyquist at this note (3 * 7007.8 Hz is under 24 kHz, 4 times it is
    // over); every partial above it folds onto the bins between them. 299 cycles in 2048 frames,
    // so every line sits on a bin of the transform. The table's stopband is 80 dB down, and the
    // first partial past it (the fourth, at 28 kHz) is a quarter of the fundamental.
    let out = play_plain(node(MinBlepWave::Saw, HIGH_NOTE, 1.0), 8 * WINDOW);
    let db = off_the_lines_db(&out, CYCLES, WINDOW, 3);
    assert!(db < -85.0, "the aliases are at {db} dB");
}

#[test]
fn a_square_at_7007_8125_hz_has_its_aliases_more_than_85_db_under_its_fundamental() {
    let out = play_plain(node(MinBlepWave::Square, HIGH_NOTE, 1.0), 8 * WINDOW);
    let db = off_the_lines_db(&out, CYCLES, WINDOW, 3);
    assert!(db < -85.0, "the aliases are at {db} dB");
}

#[test]
fn a_table_that_is_the_ideal_step_leaves_the_aliases_of_the_naive_saw() {
    // The table [0, 1] is the jump itself, so the wave is the naive saw, whose aliases the figures
    // above are measured against.
    let ideal = Arc::new(MinBlepTable::new(&[0.0, 1.0], 1.try_into().unwrap()).unwrap());
    let (oscillator_node, _) = Oscillator::<f64>::with_min_blep(
        MinBlepWave::Saw,
        ideal,
        Hz::new(HIGH_NOTE),
        Amplitude::new(1.0).unwrap(),
    );
    let out = play_plain(oscillator_node, 8 * WINDOW);
    let db = off_the_lines_db(&out, CYCLES, WINDOW, 3);
    assert!(db > -40.0, "the naive saw's aliases are at {db} dB");
}

#[test]
fn a_frequency_input_of_plus_one_octave_doubles_the_frequency_of_a_minblep_wave() {
    for wave in [MinBlepWave::Saw, MinBlepWave::Square] {
        let moved = play(
            node(wave, 500.0, 0.5),
            4,
            480,
            Source::Constant(1.0),
            Source::Silence,
        );
        let doubled = play_plain(node(wave, 1_000.0, 0.5), 4 * 480);
        assert_eq!(
            moved.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            doubled.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "{wave:?}",
        );
    }
}

#[test]
fn an_amplitude_input_of_minus_20_db_divides_a_minblep_square_by_ten() {
    let out = play(
        node(MinBlepWave::Square, 500.0, 0.5),
        1,
        480,
        Source::Silence,
        Source::Constant(-20.0),
    );
    assert_near(out[20], 0.05, 1e-12, "the high half");
}

#[test]
fn the_ports_of_a_minblep_oscillator_are_the_frequency_input_then_the_amplitude_input_then_the_output()
 {
    let mut oscillator_node = node(MinBlepWave::Saw, 440.0, 0.5);
    let (declaration, _) =
        prepare_alone::<f64>(&mut oscillator_node, &RenderConfig::default()).unwrap();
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
