//! The checks of `tutti-nodes-contract`, with events.

use crate::strip::Sides;
use crate::support::{
    BLOCK, Level, One, SHAPE, control, instrument, off, on, real_time, rules, streams, sysex,
};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{
    Gap, InputBlock, Instance, Source, event_while_skipped_is_heard, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, silent_control_equals_knob,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_nodes_instrument::{
    Instrument, InstrumentConfig, LadderFilter, MelodicPatch, SubtractiveVoice, SvfFilter,
    SynthVoice, Unison, Wave,
};
use tutti_ump::Ump;
use tutti_ump::midi1::system::RealTime;
use tutti_units::{Cents, Normalized, Resonance};
use tutti_universal_sysex::tuning::KeyTable;

/// A Bulk Tuning Dump Request of program 0 to all devices.
const REQUEST: [u8; 7] = [0xF0, 0x7E, 0x7F, 0x08, 0x00, 0x00, 0xF7];

/// Notes, levels and system messages every 700 frames, past the frames any check reads.
fn phrase() -> Vec<Timed<Ump>> {
    let mut events: Vec<_> = (0..30)
        .flat_map(|k| {
            let at = k * 700;
            [
                real_time(at + 1, RealTime::ActiveSensing),
                on(at + 5, 60),
                control(at + 101, 7, 40),
                on(at + 103, 67),
                control(at + 205, 10, 3),
                control(at + 207, 7, 127),
                off(at + 333, 67),
                off(at + 455, 60),
                real_time(at + 600, RealTime::Reset),
            ]
        })
        .collect();
    // Dump requests, so the event output gives replies within the frames every check reads.
    events.extend((0..30).flat_map(|k| sysex(k * 700 + 9, &REQUEST)));
    events.extend((0..30).flat_map(|k| effect_settings(k * 700)));
    events.sort_by_key(|event| event.offset);
    events
}

/// What gives the chorus send, and the signals of General MIDI 2's Global Parameter Control,
/// something to carry: a channel starts with no chorus send, and each signal at 0.
fn effect_settings(at: u64) -> Vec<Timed<Ump>> {
    let mut events = vec![control(at + 3, 93, 127)];
    // The reverb's time, and the chorus's rate, depth, feedback and send to the reverb.
    for (slot, parameter) in [(1, 1), (2, 1), (2, 2), (2, 3), (2, 4)] {
        let bytes = [
            0xF0, 0x7F, 0x7F, 0x04, 0x05, 1, 1, 1, 1, slot, parameter, 100, 0xF7,
        ];
        events.extend(sysex(at + 9, &bytes));
    }
    events
}

fn played<F: Float>() -> Instance<F> {
    Instance::new(instrument(4)).with_events(0, phrase())
}

/// Four voices built with a tuning.
fn tuned() -> InstrumentConfig {
    InstrumentConfig {
        tuning: Some(KeyTable::equal_temperament()),
        ..rules(4).into()
    }
}

fn played_synth<F: Float>() -> Instance<F> {
    // Built with a tuning, so that each System Reset of the phrase stores it again.
    let node = Instrument::new(tuned(), MelodicPatch, SynthVoice::new().0).0;
    Instance::new(node).with_events(0, phrase())
}

/// A subtractive voice with every term of its cutoff in play.
fn played_subtractive<F: Float>() -> Instance<F> {
    let (voice, controls) = SubtractiveVoice::new(SvfFilter);
    controls.key_track.store(Normalized::MAX);
    controls.envelope_amount.store(Cents::new(2_400.0));
    controls.velocity_amount.store(Cents::new(1_200.0));
    controls
        .filter_envelope
        .sustain
        .store(Normalized::new(0.3).unwrap());
    controls.noise.store(Normalized::new(0.25).unwrap());
    controls.lfo_cutoff.store(Cents::new(600.0));
    controls
        .lfo_pulse_width
        .store(Normalized::new(0.2).unwrap());
    controls.wave_1.store(Wave::Pulse);
    let node = Instrument::new(tuned(), MelodicPatch, voice).0;
    Instance::new(node).with_events(0, phrase())
}

/// A subtractive voice with the ladder and noise.
fn played_ladder<F: Float>() -> Instance<F> {
    let (voice, controls) = SubtractiveVoice::new(LadderFilter::default());
    controls
        .filter
        .resonance
        .store(Resonance::new(0.7).unwrap());
    controls.noise.store(Normalized::new(0.25).unwrap());
    let node = Instrument::new(rules(4), MelodicPatch, voice).0;
    Instance::new(node).with_events(0, phrase())
}

/// A subtractive voice with both oscillators in a supersaw's copies.
fn played_unison<F: Float>() -> Instance<F> {
    let (voice, controls) = SubtractiveVoice::new(SvfFilter);
    controls.wave_2.store(Wave::Pulse);
    controls.level_2.store(Normalized::new(0.5).unwrap());
    controls.tune_2.store(Cents::new(7.0));
    controls.noise.store(Normalized::new(0.25).unwrap());
    let voice = voice.with_unison(Unison::supersaw());
    let node = Instrument::new(rules(4), MelodicPatch, voice).0;
    Instance::new(node).with_events(0, phrase())
}

/// The same phrase on one voice, so that every second note steals it.
fn played_stealing<F: Float>() -> Instance<F> {
    let node = Instrument::new(rules(1), MelodicPatch, SynthVoice::new().0).0;
    Instance::new(node).with_events(0, phrase())
}

/// The same phrase on voices of two sides, so the strip's stereo law runs.
fn played_sides<F: Float>() -> Instance<F> {
    let node = Instrument::new(rules(4), One, Sides::new(0.5, -0.25)).0;
    Instance::new(node).with_events(0, phrase())
}

fn every_width<F: Float>() {
    checks(played_sides::<F>);
    checks(played_stealing::<F>);
    checks(played::<F>);
    checks(played_synth::<F>);
    checks(played_subtractive::<F>);
    checks(played_ladder::<F>);
    checks(played_unison::<F>);
}

fn checks<F: Float>(make: fn() -> Instance<F>) {
    let config = RenderConfig::default();
    writes_every_output_sample(make, SHAPE, config).unwrap();
    non_finite_input_does_not_latch(make, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(make, SHAPE, config).unwrap();
    first_call_equals_silence_before(make, SHAPE, config, tutti_units::Frame::new(1_003)).unwrap();
    silent_control_equals_knob(make, SHAPE, config).unwrap();
    process_does_not_allocate(make, SHAPE, config).unwrap();
}

#[test]
fn an_instrument_writes_cuts_starts_and_allocates_as_the_contract_says_at_f32() {
    every_width::<f32>();
}

#[test]
fn an_instrument_writes_cuts_starts_and_allocates_as_the_contract_says_at_f64() {
    every_width::<f64>();
}

#[test]
fn the_widths_of_an_instrument_agree() {
    f32_agrees_with_f64(
        played::<f32>,
        played::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
    f32_agrees_with_f64(
        played_synth::<f32>,
        played_synth::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
    f32_agrees_with_f64(
        played_subtractive::<f32>,
        played_subtractive::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
    f32_agrees_with_f64(
        played_ladder::<f32>,
        played_ladder::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
    f32_agrees_with_f64(
        played_unison::<f32>,
        played_unison::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

/// The node sleeps while no voice sounds, a sleeping node is woken by its next note, and
/// honouring its reports gives the same bits.
#[test]
fn an_instrument_sleeps_exactly_while_no_voice_sounds() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 30];
    let make = || {
        Instance::<f64>::new(instrument(4))
            .with_events(
                0,
                [
                    control(3, 7, 90),
                    on(700, 60),
                    off(750, 60),
                    on(1_300, 62),
                    off(1_400, 62),
                ],
            )
            .with_quiet_event_outputs()
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &script).unwrap();
    // Blocks 1 to 9 (the control change is in block 0). The first note starts in block 10 and
    // ends in block 11, which has sound, so block 12 reports: blocks 13 to 19. The second ends
    // in block 21, so block 22 reports: blocks 23 to 29.
    assert_eq!(summary.skipped, 9 + 7 + 7, "{summary:?}");
}

/// A voice that is silent for its first 200 frames, as one with a delayed onset is, keeps the
/// node awake, and is heard when its sound starts.
#[test]
fn an_instrument_with_a_voice_not_yet_heard_stays_awake() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 8];
    let make = || {
        let node = Instrument::new(rules(4), One, Level::delayed(200)).0;
        Instance::<f64>::new(node)
            .with_events(0, [on(3, 60)])
            .with_quiet_event_outputs()
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &script).unwrap();
    assert_eq!(summary.skipped, 0, "{summary:?}");
    let [left, _] = streams::<f64>(make(), 8);
    assert!(left[202] == 0.0 && left[203] > 0.0, "{:?}", &left[202..204]);
}

#[test]
fn an_event_wakes_a_sleeping_instrument() {
    let script = Gap::new(110);
    event_while_skipped_is_heard(
        || Instance::<f64>::new(instrument(4)).with_quiet_event_outputs(),
        0,
        on(0, 60).value,
        SHAPE,
        RenderConfig::default(),
        script,
        0.0,
    )
    .unwrap();
}
