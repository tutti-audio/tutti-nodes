//! The checks of `tutti-nodes-contract`, with events.

use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::midi::timed;
use tutti_nodes_contract::{
    Instance, Source, Step, f32_agrees_with_f64, first_call_equals_silence_before, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    silent_control_equals_cell, writes_every_output_sample,
};
use tutti_soundfont_file_testing::amount;
use tutti_ump::{Group, Ump, sysex7};

use crate::support::{
    BLOCK, EXCLUSIVE_CLASS, HALF, SHAPE, SINE, control, node, off, on, one, zone,
};

/// A Bulk Tuning Dump Request of program 0 to all devices.
const REQUEST: [u8; 7] = [0xF0, 0x7E, 0x7F, 0x08, 0x00, 0x00, 0xF7];

/// The packets of [`REQUEST`] at `frame`.
fn request(frame: u64) -> impl Iterator<Item = Timed<Ump>> {
    let message = sysex7::Message::try_from(&REQUEST[..]).expect("a System Exclusive message");
    message
        .packets(Group::MIN)
        .map(move |packet| timed(frame, packet))
}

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
    events.sort_by_key(|event| event.offset);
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
    writes_every_output_sample(make, SHAPE, config);
    non_finite_input_does_not_latch(make, SHAPE, config);
    output_does_not_depend_on_the_cut(make, SHAPE, config);
    first_call_equals_silence_before(make, SHAPE, config, 1_003);
    silent_control_equals_cell(make, SHAPE, config);
    process_does_not_allocate(make, SHAPE, config);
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
        1e-6,
    );
}

/// The node sleeps once its released notes have ended.
#[test]
fn a_soundfont_instrument_sleeps_once_its_note_has_ended() {
    let script = vec![Step::new(BLOCK, Source::Silence, Source::Silence); 30];
    let make = || {
        let bank = one(vec![zone((0, 127), HALF, &[])]);
        Instance::<f64>::new(node(bank))
            .with_events(0, [on(700, 60, 127), off(750, 60)])
            .with_quiet_event_outputs()
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &script);
    assert!(summary.skipped > 20, "{summary:?}");
}
