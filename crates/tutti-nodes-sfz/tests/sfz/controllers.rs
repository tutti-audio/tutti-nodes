//! The instrument's own controllers, above 137, which the app sets and no message carries.

use std::sync::atomic::Ordering;

use tutti_param::Controls;
use tutti_sfz_file::SourceNumber;
use tutti_units::Normalized;

use crate::support::*;

const CC200: SourceNumber = SourceNumber::new(200);

fn value(value: f64) -> Normalized {
    Normalized::new(value).expect("0 to 1")
}

/// A constant half that starts when controller 200 moves into its upper half; the file sets
/// the controller to a quarter.
const ON_LOCC: &str = "<control> set_hdcc200=0.25\n\
                       <region> sample=c5.wav key=60 amp_veltrack=0 on_locc200=64 on_hicc200=127";

/// A constant half on key 60 while controller 200 is in its upper half.
const LOCC: &str = "<region> sample=c5.wav key=60 amp_veltrack=0 locc200=64";

/// The MIDI System Reset.
fn reset() -> Vec<tutti_events::Timed<tutti_ump::Ump>> {
    vec![system_reset(0)]
}

#[test]
fn a_controller_reads_what_was_set_else_the_files() {
    let rig = Rig::new(ON_LOCC, config(8));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.25));
    knob(&rig.controls, 200).store(value(0.75));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.75));
    // Controller 201 is one the file does not have, and 7 is MIDI's.
    for number in [SourceNumber::new(201), SourceNumber::new(7)] {
        let controllers = &rig.controls.controllers;
        assert!(controllers.find_by_number(number).is_none(), "{number:?}");
    }
}

#[test]
fn a_set_that_crosses_on_locc_starts_the_region_once() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    near(rig.play(600, &[])[599], 0.0);
    knob(&rig.controls, 200).store(value(0.75));
    let out = rig.play_in(64, 1_200, &[]);
    near(out[0], level(0.5));
    near(out[1_199], level(0.5));
    assert_eq!(rig.controls.readings.sounding.get(), 1);
    // The same value again is no message; another within the range is.
    knob(&rig.controls, 200).store(value(0.75));
    near(rig.play(300, &[])[299], level(0.5));
    knob(&rig.controls, 200).store(value(0.8));
    near(rig.play(300, &[])[299], 2.0 * level(0.5));
}

/// Of several sets between two blocks the node takes the last.
#[test]
fn the_last_set_before_a_block_is_taken() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    rig.play(300, &[]);
    knob(&rig.controls, 200).store(value(0.75));
    knob(&rig.controls, 200).store(value(0.25));
    near(rig.play(300, &[])[299], 0.0);
}

/// A block's notes find the value set before it.
#[test]
fn a_set_is_taken_before_the_blocks_events() {
    let mut rig = Rig::new(LOCC, config(8));
    near(rig.play(300, &[on(0, 60), off(100, 60)])[10], 0.0);
    knob(&rig.controls, 200).store(value(0.75));
    near(rig.play(300, &[on(0, 60)])[0], level(0.5));
}

/// The node sleeps once nothing sounds; a set wakes it.
#[test]
fn a_set_wakes_an_idle_node() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    rig.honour_idle();
    near(rig.play(600, &[])[599], 0.0);
    knob(&rig.controls, 200).store(value(0.75));
    near(rig.play(300, &[])[299], level(0.5));
}

/// What is set before the node is in a graph starts nothing and takes no turn of a round
/// robin, and a note finds it.
#[test]
fn a_set_before_the_node_is_prepared_starts_nothing() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 on_locc200=64 on_hicc200=127 \
                    seq_length=2 seq_position=1\n\
                <region> sample=c3.wav key=62 amp_veltrack=0 locc200=64";
    let (node, controls) = tutti_nodes_sfz::SfzNode::new(loaded::<f64>(text), config(8));
    knob(&controls, 200).store(value(0.75));
    let mut rig = Rig::from_node(node, controls);
    near(rig.play(300, &[])[299], 0.0);
    near(rig.play(300, &[on(0, 62)])[299], level(0.3));
    rig.play(300, &[control(0, 120, 0)]);
    knob(&rig.controls, 200).store(value(0.25));
    rig.play(300, &[]);
    knob(&rig.controls, 200).store(value(0.9));
    // The first of the two turns.
    near(rig.play(300, &[])[299], level(0.5));
}

#[test]
fn a_reset_keeps_what_the_app_set() {
    let mut rig = Rig::new(LOCC, config(8));
    knob(&rig.controls, 200).store(value(0.75));
    rig.play(300, &[]);
    rig.play(300, &reset());
    assert_eq!(knob(&rig.controls, 200).load(), value(0.75));
    near(rig.play(300, &[on(0, 60)])[299], level(0.5));
}

/// After a reset the value set is still the controller's: setting it again is no message.
#[test]
fn a_reset_starts_nothing_by_what_the_app_set() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    knob(&rig.controls, 200).store(value(0.75));
    near(rig.play(300, &[])[299], level(0.5));
    near(rig.play(300, &reset())[299], 0.0);
    knob(&rig.controls, 200).store(value(0.75));
    near(rig.play(300, &[])[299], 0.0);
}

/// A value that has not changed is no message: a `stop_loccN` region whose range the value is
/// already in plays on.
#[test]
fn only_a_changed_value_is_a_message() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 stop_locc200=64 stop_hicc200=127";
    let mut rig = Rig::new(text, config(8));
    knob(&rig.controls, 200).store(value(0.75));
    rig.play(300, &[]);
    rig.play(300, &[on(0, 60)]);
    near(rig.play(900, &[])[899], level(0.5));
    knob(&rig.controls, 200).store(value(0.8));
    near(rig.play(900, &[])[899], 0.0);
}

/// The file says what each controller does, so a Controller Destination Setting (CA-022), whose
/// response General MIDI 2 section 4.6 defines, moves nothing: CC 1 routed to Pitch Control
/// still sets the amplitude, and leaves the pitch where it is.
#[test]
fn a_controller_destination_setting_leaves_a_controller_to_the_file() {
    let mut rig = Rig::new(
        "<region> sample=ramp.wav key=60 amp_veltrack=0 amplitude_oncc1=100",
        config(8),
    );
    // CC 1 to Pitch Control at 4CH, an octave up at the controller's top.
    let mut events = sysex(
        0,
        &[0xF0, 0x7F, 0x7F, 0x09, 0x03, 0x00, 0x01, 0x00, 0x4C, 0xF7],
    );
    events.extend([control(0, 1, 127), on(0, 60)]);
    let out = rig.play(1_000, &events);
    near(out[999], level(999.0 / 100_000.0));
}

/// Two constants, of `tenths` on `key`, whose controller 200 raises the volume to 6 dB.
pub(crate) fn raised(start: u8, tenths: u8, key: u8) -> String {
    format!(
        "<control> set_hdcc200={start}\n\
         <region> sample=c{tenths}.wav key={key} amp_veltrack=0 volume_oncc200=6\n"
    )
}

/// What a controller of `volume_oncc200=6` at `value` multiplies a level by.
pub(crate) fn raise(value: f64) -> f64 {
    10.0_f64.powf(6.0 * value / 20.0)
}

/// The level 600 frames after the block that starts with `events`.
pub(crate) fn after_a_ramp(rig: &mut Rig, events: &[tutti_events::Timed<tutti_ump::Ump>]) -> f64 {
    rig.play(600, events)[599]
}

#[test]
fn a_knob_taken_before_a_set_moves_the_new_instrument() {
    let mut rig = Rig::new(&raised(0, 5, 60), config(8));
    let taken = knob(&rig.controls, 200);
    rig.controls.set(loaded::<f64>(&raised(0, 3, 62)));
    taken.store(value(0.5));
    near(
        after_a_ramp(&mut rig, &[on(0, 62)]),
        level(0.3) * raise(0.5),
    );
}

#[test]
fn a_sounding_voice_keeps_its_level_when_a_new_file_starts_the_controller_elsewhere() {
    let mut rig = Rig::new(&raised(0, 5, 60), config(8));
    near(after_a_ramp(&mut rig, &[on(0, 60)]), level(0.5));

    // Unmoved, so the knob takes the new file's start, which the file before does not hear.
    rig.controls.set(loaded::<f64>(&raised(1, 3, 62)));
    assert_eq!(knob(&rig.controls, 200).load(), value(1.0));
    near(after_a_ramp(&mut rig, &[]), level(0.5));
    near(
        after_a_ramp(&mut rig, &[on(0, 62)]),
        level(0.5) + level(0.3) * raise(1.0),
    );

    // Nor a later write of that knob.
    knob(&rig.controls, 200).store(value(0.5));
    near(
        after_a_ramp(&mut rig, &[]),
        level(0.5) + level(0.3) * raise(0.5),
    );
}

#[test]
fn the_file_before_follows_a_knob_the_new_file_left_alone() {
    let mut rig = Rig::new(&raised(0, 5, 60), config(8));
    near(after_a_ramp(&mut rig, &[on(0, 60)]), level(0.5));
    rig.controls.set(loaded::<f64>(&raised(0, 3, 62)));
    near(
        after_a_ramp(&mut rig, &[on(0, 62)]),
        level(0.5) + level(0.3),
    );
    knob(&rig.controls, 200).store(value(1.0));
    near(
        after_a_ramp(&mut rig, &[]),
        (level(0.5) + level(0.3)) * raise(1.0),
    );
}

/// A moved knob keeps the app's value over a `set`, and the file before goes on following it.
/// Moved back to where the last file started it, it counts as not moved.
#[test]
fn a_moved_knob_keeps_its_value_and_an_unmoved_one_takes_the_new_start() {
    let mut rig = Rig::new(&raised(0, 5, 60), config(8));
    knob(&rig.controls, 200).store(value(0.5));
    near(
        after_a_ramp(&mut rig, &[on(0, 60)]),
        level(0.5) * raise(0.5),
    );
    rig.controls.set(loaded::<f64>(&raised(1, 3, 62)));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.5));
    near(after_a_ramp(&mut rig, &[]), level(0.5) * raise(0.5));
    knob(&rig.controls, 200).store(value(0.0));
    near(after_a_ramp(&mut rig, &[]), level(0.5));

    // The last file starts it at 1.
    knob(&rig.controls, 200).store(value(1.0));
    rig.controls.set(loaded::<f64>(&raised(0, 2, 64)));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.0));
}

#[test]
fn a_knob_the_new_file_lacks_does_nothing_until_a_later_file_has_it() {
    let mut rig = Rig::new(&raised(0, 5, 60), config(8));
    let taken = knob(&rig.controls, 200);
    rig.controls.set(loaded::<f64>(
        "<region> sample=c3.wav key=62 amp_veltrack=0",
    ));
    assert!(rig.controls.controllers.is_empty());
    assert!(rig.controls.controllers.find_by_number(CC200).is_none());
    taken.store(value(1.0));
    near(after_a_ramp(&mut rig, &[on(0, 62)]), level(0.3));
    rig.controls.set(loaded::<f64>(&raised(0, 2, 64)));
    // Moved while no file had it: the value is the app's.
    near(
        after_a_ramp(&mut rig, &[control(0, 120, 0), on(0, 64)]),
        level(0.2) * raise(1.0),
    );
}

#[test]
fn a_fork_knows_which_knobs_were_moved() {
    let file = |start: &str| {
        format!(
            "<control> set_hdcc200={start} set_hdcc201={start}\n\
             <region> sample=c5.wav key=60 amplitude_oncc200=100 amplitude_oncc201=100\n"
        )
    };
    let rig = Rig::new(&file("0.25"), config(8));
    knob(&rig.controls, 200).store(value(0.5));
    let (_node, fork) = rig.controls.fork();
    fork.set(loaded::<f64>(&file("1")));
    assert_eq!(knob(&fork, 200).load(), value(0.5));
    assert_eq!(knob(&fork, 201).load(), value(1.0));
    assert_eq!(knob(&rig.controls, 201).load(), value(0.25));
}

/// Three controllers, two under one label.
const LABELLED: &str = "<control> label_cc201=Tone label_cc200=Tone label_cc300=Air set_hdcc300=0.5\n\
                        <region> sample=c5.wav key=60 amplitude_oncc200=1 amplitude_oncc201=1\n\
                        amplitude_oncc300=1";

#[test]
fn the_knobs_are_found_by_number_and_label_in_the_order_of_their_numbers() {
    let rig = Rig::new(LABELLED, config(8));
    let controllers = &rig.controls.controllers;
    let listed: Vec<_> = controllers
        .iter()
        .map(|(number, label, cell)| (number.get(), label, cell.load()))
        .collect();
    let tone = || Some("Tone".to_owned());
    assert_eq!(
        listed,
        [
            (200, tone(), value(0.0)),
            (201, tone(), value(0.0)),
            (300, Some("Air".to_owned()), value(0.5)),
        ]
    );
    assert_eq!(controllers.len(), 3);
    // The first of two equal labels, by number.
    assert_eq!(
        controllers.find_number("Tone"),
        Some(SourceNumber::new(200))
    );
    assert!(
        controllers
            .find("Tone")
            .expect("one")
            .ptr_eq(&knob(&rig.controls, 200))
    );
    assert_eq!(controllers.find_label(SourceNumber::new(201)), tone());
    assert!(controllers.find("tone").is_none());
    assert_eq!(controllers.find_label(SourceNumber::new(7)), None);
}

/// A save by the names of [`Controls`] and a load into another node of the file.
#[test]
fn the_knobs_are_saved_and_loaded_by_number() {
    let rig = Rig::new(LABELLED, config(8));
    knob(&rig.controls, 201).store(value(0.75));
    let saved: Vec<(String, f64)> = rig
        .controls
        .params()
        .iter()
        .map(|param| {
            (
                param.name().to_owned(),
                param.cell().load(Ordering::Acquire),
            )
        })
        .collect();
    let names: Vec<&str> = saved.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "level",
            "controllers.cc200",
            "controllers.cc201",
            "controllers.cc300"
        ]
    );

    let other = Rig::new(LABELLED, config(8));
    for param in other.controls.params() {
        let (_, value) = saved
            .iter()
            .find(|(name, _)| name == param.name())
            .expect("the same names");
        param.cell().store(*value, Ordering::Release);
    }
    assert_eq!(knob(&other.controls, 201).load(), value(0.75));
    assert_eq!(knob(&other.controls, 300).load(), value(0.5));
}
