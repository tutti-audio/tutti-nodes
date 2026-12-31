//! The checks of `tutti-nodes-contract`, with events.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{
    InputBlock, Instance, Source, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_soundfont_file_testing::amount;
use tutti_ump::Ump;

use crate::support::{
    BLOCK, EXCLUSIVE_CLASS, HALF, SHAPE, SINE, control, node, off, on, one, request,
    system_exclusive, zone,
};

/// Notes and controllers every 700 frames, past the frames any check reads.
fn phrase() -> Vec<Timed<Ump>> {
    let mut events: Vec<_> = (0..30)
        .flat_map(|k| {
            let at = k * 700;
            [
                on(at + 5, 60, 100),
                control(at + 101, 7, 40),
                on(at + 103, 67, 90),
                control(at + 205, 10, 3),
                control(at + 207, 1, 127),
                off(at + 333, 67),
                off(at + 455, 60),
            ]
        })
        .collect();
    // Dump requests, so the event output gives replies within the frames every check reads.
    events.extend((0..30).flat_map(|k| request(k * 700 + 9)));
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
        events.extend(system_exclusive(at + 9, &bytes));
    }
    events
}

fn played<F: Float>() -> Instance<F> {
    let class = [amount(EXCLUSIVE_CLASS, 1)];
    let bank = one(vec![
        zone((0, 63), SINE, &class),
        zone((64, 127), HALF, &class),
        zone((0, 127), SINE, &[]),
    ]);
    Instance::new(node(bank)).with_events(0, phrase())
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
fn a_soundfont_instrument_passes_the_checks_at_f32() {
    checks(played::<f32>);
}

#[test]
fn a_soundfont_instrument_passes_the_checks_at_f64() {
    checks(played::<f64>);
}

#[test]
fn the_widths_of_a_soundfont_instrument_agree() {
    f32_agrees_with_f64(
        played::<f32>,
        played::<f64>,
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    )
    .unwrap();
}

/// The node sleeps once its released notes have ended.
#[test]
fn a_soundfont_instrument_sleeps_once_its_note_has_ended() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 30];
    let make = || {
        let bank = one(vec![zone((0, 127), HALF, &[])]);
        Instance::<f64>::new(node(bank))
            .with_events(0, [on(700, 60, 127), off(750, 60)])
            .with_quiet_event_outputs()
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &script).unwrap();
    assert!(summary.skipped > 20, "{summary:?}");
}
