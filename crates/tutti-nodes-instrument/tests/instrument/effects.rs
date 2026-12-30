//! Global Parameter Control of the reverb and the chorus (GM2 sections 4.4 and 4.5), as the
//! instrument's control outputs: each is what the effect's cell at the initial status is moved
//! by, so the effect's parameter is the specification's figure.

use crate::support::{BLOCK, SHAPE, assert_stream, instrument, setting_streams, sysex};
use tutti_events::Timed;
use tutti_graph_contract::{InputBlock, Instance, Source, idle_is_honest};
use tutti_graph_node::RenderConfig;
use tutti_nodes_instrument::EffectSettings;
use tutti_ump::Ump;

const REVERB: u8 = 1;
const CHORUS: u8 = 2;

/// A Global Parameter Control of GM2's effect `slot` to all devices, at `frame` (CA-024).
fn set(frame: u64, slot: u8, parameter: u8, value: u8) -> Vec<Timed<Ump>> {
    let head = [0xF0, 0x7F, 0x7F, 0x04, 0x05, 0x01, 0x01, 0x01, 0x01];
    let mut bytes = head.to_vec();
    bytes.extend([slot, parameter, value, 0xF7]);
    sysex(frame, &bytes)
}

/// The last value of each control output after `events`.
fn after(events: Vec<Timed<Ump>>) -> [f64; 5] {
    let node = Instance::<f64>::new(instrument(4)).with_events(0, events);
    setting_streams(node, 4).map(|stream| *stream.last().expect("frames"))
}

/// The seconds of a Reverb Time value: `value = ln(rt) / 0.025 + 40` (section 4.4.2).
fn seconds(value: u8) -> f64 {
    ((f64::from(value) - 40.0) * 0.025).exp()
}

/// Sections 4.5.2 to 4.5.5: the Mod Rate in hertz, half the peak-to-peak Mod Depth in seconds,
/// the Feedback and the Send to Reverb as parts of one.
fn figures(rate: u8, depth: u8, feedback: u8, send: u8) -> [f64; 4] {
    [
        f64::from(rate) * 0.122,
        (f64::from(depth) + 1.0) / 3.2 / 2.0 / 1000.0,
        f64::from(feedback) * 0.763 / 100.0,
        f64::from(send) * 0.787 / 100.0,
    ]
}

/// What the four chorus outputs are for `figures`: moved from Chorus 3, `(8, 3, 19, 0)` in the
/// table of section 4.5.1, by the law of each control input. A rate of 0 Hz is `2^-64` of it.
fn chorus_outputs([rate, depth, feedback, send]: [f64; 4]) -> [f64; 4] {
    let [rate0, depth0, feedback0, _] = figures(3, 19, 8, 0);
    [
        (rate / rate0).log2().max(-64.0),
        depth - depth0,
        feedback - feedback0,
        send,
    ]
}

fn assert_close(got: &[f64], want: &[f64], what: &str) {
    assert!(
        got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
        "{what}: got {got:?}, want {want:?}"
    );
}

/// Section 4.4.1 and 4.4.2: each Reverb Type sets the Reverb Time of the table.
#[test]
fn each_reverb_type_gives_its_tables_reverb_time() {
    for (number, value) in [(0, 44), (1, 50), (2, 56), (3, 64), (4, 64), (8, 50)] {
        // A long time first, so that a type that changes nothing is seen.
        let mut events = set(0, REVERB, 1, 100);
        events.extend(set(1, REVERB, 0, number));
        let [time, ..] = after(events);
        assert_close(
            &[time],
            &[seconds(value) - seconds(64)],
            &format!("type {number}"),
        );
    }
}

/// Section 4.4.2: the Reverb Time value gives the seconds of the formula.
#[test]
fn a_reverb_time_value_gives_its_seconds() {
    for value in [0, 40, 93, 127] {
        let [time, ..] = after(set(0, REVERB, 1, value));
        assert_close(
            &[time],
            &[seconds(value) - seconds(64)],
            &format!("time {value}"),
        );
    }
}

/// Section 4.5.1's table: each Chorus Type sets the Feedback, Mod Rate, Mod Depth and Send to
/// Reverb of its row.
#[test]
fn each_chorus_type_gives_its_tables_parameters() {
    let table = [
        (0, 0, 3, 5),
        (1, 5, 9, 19),
        (2, 8, 3, 19),
        (3, 16, 9, 16),
        (4, 64, 2, 24),
        (5, 112, 1, 5),
    ];
    for (number, feedback, rate, depth) in table {
        // A send first, which every row turns off.
        let mut events = set(0, CHORUS, 4, 100);
        events.extend(set(1, CHORUS, 0, number));
        let [_, chorus @ ..] = after(events);
        let want = chorus_outputs(figures(rate, depth, feedback, 0));
        assert_close(&chorus, &want, &format!("type {number}"));
    }
}

/// Sections 4.5.2 to 4.5.5: each parameter alone moves its own output by its formula.
#[test]
fn each_chorus_parameter_gives_its_formulas_value() {
    let start = chorus_outputs(figures(3, 19, 8, 0));
    for value in [0, 1, 50, 127] {
        let want = chorus_outputs(figures(value, value, value, value));
        for parameter in 1..=4_u8 {
            let at = usize::from(parameter - 1);
            let mut only = start;
            only[at] = want[at];
            let [time, chorus @ ..] = after(set(0, CHORUS, parameter, value));
            assert_close(
                &chorus,
                &only,
                &format!("parameter {parameter}, value {value}"),
            );
            assert_eq!(time, 0.0);
        }
    }
}

/// A setting changes on the frame of its message, at any position in a block.
#[test]
fn a_setting_changes_at_its_messages_frame() {
    let node = Instance::<f64>::new(instrument(4)).with_events(0, set(100, CHORUS, 4, 127));
    let [.., send] = setting_streams(node, 4);
    assert_stream(
        &send,
        |n| if n < 100 { 0.0 } else { 127.0 * 0.787 / 100.0 },
        1e-12,
        "send",
    );
}

/// The settings the effect nodes' cells start at are the Large Hall's and Chorus 3's.
#[test]
fn the_initial_settings_are_the_large_hall_and_chorus_3() {
    let initial = EffectSettings::initial();
    let [rate, depth, feedback, _] = figures(3, 19, 8, 0);
    assert_close(
        &[
            initial.reverb_time.get(),
            initial.chorus_rate.get(),
            initial.chorus_depth.get(),
            initial.chorus_feedback.get(),
        ],
        &[seconds(64), rate, depth, feedback],
        "initial",
    );
    assert_eq!(after(Vec::new()), [0.0; 5]);
}

/// A node with no voice is skipped with its effect settings where its messages left them, the
/// bits a call would give; GM2 System On returns them to 0 and it sleeps there.
#[test]
fn an_instrument_with_an_effect_setting_sleeps_at_it_until_a_reset() {
    let script = vec![InputBlock::new(BLOCK, Source::Silence, Source::Silence); 8];
    let make = || {
        let mut events = set(3, REVERB, 1, 100);
        events.extend(sysex(
            4 * BLOCK as u64,
            &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7],
        ));
        Instance::<f64>::new(instrument(4))
            .with_events(0, events)
            .with_quiet_event_outputs()
    };
    let summary = idle_is_honest(make, SHAPE, RenderConfig::default(), &script).unwrap();
    // Block 0 gives the time and reports: blocks 1 to 3. Block 4 returns it: blocks 5 to 7.
    assert_eq!(summary.skipped, 6, "{summary:?}");
    let [time, ..] = setting_streams(make(), 8);
    assert!(
        time[4 * BLOCK - 1] > 0.0 && time[4 * BLOCK] == 0.0,
        "{time:?}"
    );
}
