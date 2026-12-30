//! The tuning an instrument is built with (`Instrument::with_tuning`), read off the frequency of
//! a note: A4 at 432 Hz is a table, and a key of it sounds at `432 * 2^((key - 69) / 12)` Hz.

use crate::support::{control, frequency, on, real_time, rules, streams, sysex};
use tutti_events::Timed;
use tutti_graph_contract::Instance;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_instrument::{Instrument, InstrumentConfig, MelodicPatch, SynthVoice};
use tutti_ump::Ump;
use tutti_ump::midi1::system::RealTime;
use tutti_units::{Hz, Normalized, Seconds, Semitones};
use tutti_universal_sysex::tuning::{FrequencyData, KeyTable};

/// Twelve equal steps with A4 at 432 Hz. Key 0 would lie below note 0, so it is "no change".
fn a432() -> KeyTable {
    let below = 12.0 * (432.0_f64 / 440.0).log2();
    KeyTable::from_pitches(|key| {
        Some(Semitones::new(f64::from(key.get()) + below))
            .filter(|&pitch| FrequencyData::checked_nearest(pitch).is_some())
    })
    .unwrap()
}

/// An instrument of `SynthVoice`s built with [`a432`], whose filter passes a note near A4 as
/// little more than its fundamental.
fn tuned() -> Instrument<SynthVoice, MelodicPatch> {
    let (voice, controls) = SynthVoice::new();
    controls.cutoff.store(Hz::new(440.0));
    controls.attack.store(Seconds::new(0.0));
    controls.sustain.store(Normalized::MAX);
    let config = InstrumentConfig {
        tuning: Some(a432()),
        ..rules(4).into()
    };
    Instrument::new(config, MelodicPatch, voice).0
}

/// The frequency `node` settles at over the second half of a second, given `events`.
fn heard(node: Instrument<SynthVoice, MelodicPatch>, events: Vec<Timed<Ump>>) -> f64 {
    let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), 750);
    frequency(&left[24_000..])
}

#[track_caller]
fn at(got: f64, hz: f64) {
    assert!((got - hz).abs() < 0.05, "got {got} Hz, want {hz}");
}

/// MIDI Tuning's real-time Single Note Tuning Change of program 0: key 69 sounds as note 71.
fn retune(frame: u64) -> Vec<Timed<Ump>> {
    sysex(
        frame,
        &[0xF0, 0x7F, 0x7F, 0x08, 0x02, 0, 1, 69, 71, 0, 0, 0xF7],
    )
}

/// The frequency of note 71 in equal temperament with A4 at 440 Hz.
fn b4() -> f64 {
    440.0 * (2.0_f64 / 12.0).exp2()
}

#[test]
fn a_note_sounds_at_the_tuning_the_instrument_was_built_with() {
    at(heard(tuned(), vec![on(0, 69)]), 432.0);
    at(heard(tuned(), vec![on(0, 57)]), 216.0);
}

#[test]
fn the_tuning_built_in_is_there_at_a_second_prepare() {
    let mut node = tuned();
    let first = prepare_alone::<f64>(&mut node, &RenderConfig::default());
    drop(first.expect("the instrument prepares"));
    at(heard(node, vec![on(0, 69)]), 432.0);
}

#[test]
fn a_real_time_change_moves_a_sounding_note_off_the_tuning_built_in() {
    let mut events = vec![on(0, 69)];
    events.extend(retune(12_000));
    at(heard(tuned(), events), b4());
}

#[test]
fn a_system_reset_brings_back_the_tuning_built_in() {
    let mut events = retune(0);
    events.push(real_time(100, RealTime::Reset));
    events.push(on(200, 69));
    at(heard(tuned(), events), 432.0);
}

/// General MIDI 2's initial status is equal temperament on every channel, with the programs
/// kept: the table comes back to a channel that selects program 0 again (RPN 00/03).
#[test]
fn a_general_midi_system_on_is_equal_temperament_until_the_tuning_is_selected() {
    let system_on = || sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]);
    let mut events = system_on();
    events.push(on(100, 69));
    at(heard(tuned(), events), 440.0);
    let mut events = system_on();
    events.extend([control(10, 101, 0), control(11, 100, 3), control(12, 6, 0)]);
    events.push(on(100, 69));
    at(heard(tuned(), events), 432.0);
}
