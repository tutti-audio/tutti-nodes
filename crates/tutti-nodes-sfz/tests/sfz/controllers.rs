//! The instrument's own controllers, above 137, which the app sets and no message carries.

use tutti_nodes_sfz::ControllerError;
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
    let mut rig = Rig::new(ON_LOCC, config(8));
    assert_eq!(rig.controls.controller(CC200), Ok(value(0.25)));
    assert_eq!(rig.controls.set_controller(CC200, value(0.75)), Ok(()));
    assert_eq!(rig.controls.controller(CC200), Ok(value(0.75)));
    // Controller 201 is one the file does not have, and 7 is MIDI's.
    for number in [SourceNumber::new(201), SourceNumber::new(7)] {
        let unknown = Err(ControllerError::Unknown(number));
        assert_eq!(rig.controls.set_controller(number, value(0.5)), unknown);
        assert_eq!(rig.controls.controller(number).map(|_| ()), unknown);
    }
}

#[test]
fn a_set_that_crosses_on_locc_starts_the_region_once() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    near(rig.play(600, &[])[599], 0.0);
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    let out = rig.play_in(64, 1_200, &[]);
    near(out[0], level(0.5));
    near(out[1_199], level(0.5));
    assert_eq!(rig.controls.readings.sounding.get(), 1);
    // The same value again is no message; another within the range is.
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    near(rig.play(300, &[])[299], level(0.5));
    rig.controls
        .set_controller(CC200, value(0.8))
        .expect("its own");
    near(rig.play(300, &[])[299], 2.0 * level(0.5));
}

/// Of several sets between two blocks the node takes the last.
#[test]
fn the_last_set_before_a_block_is_taken() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    rig.play(300, &[]);
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    rig.controls
        .set_controller(CC200, value(0.25))
        .expect("its own");
    near(rig.play(300, &[])[299], 0.0);
}

/// A block's notes find the value set before it.
#[test]
fn a_set_is_taken_before_the_blocks_events() {
    let mut rig = Rig::new(LOCC, config(8));
    near(rig.play(300, &[on(0, 60), off(100, 60)])[10], 0.0);
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    near(rig.play(300, &[on(0, 60)])[0], level(0.5));
}

/// The node sleeps once nothing sounds; a set wakes it.
#[test]
fn a_set_wakes_an_idle_node() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    rig.honour_idle();
    near(rig.play(600, &[])[599], 0.0);
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    near(rig.play(300, &[])[299], level(0.5));
}

/// What is set before the node is in a graph starts nothing and takes no turn of a round
/// robin, and a note finds it.
#[test]
fn a_set_before_the_node_is_prepared_starts_nothing() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 on_locc200=64 on_hicc200=127 \
                    seq_length=2 seq_position=1\n\
                <region> sample=c3.wav key=62 amp_veltrack=0 locc200=64";
    let (node, mut controls) = tutti_nodes_sfz::SfzNode::new(loaded::<f64>(text), config(8));
    controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    let mut rig = Rig::from_node(node, controls);
    near(rig.play(300, &[])[299], 0.0);
    near(rig.play(300, &[on(0, 62)])[299], level(0.3));
    rig.play(300, &[control(0, 120, 0)]);
    rig.controls
        .set_controller(CC200, value(0.25))
        .expect("its own");
    rig.play(300, &[]);
    rig.controls
        .set_controller(CC200, value(0.9))
        .expect("its own");
    // The first of the two turns.
    near(rig.play(300, &[])[299], level(0.5));
}

#[test]
fn a_reset_keeps_what_the_app_set() {
    let mut rig = Rig::new(LOCC, config(8));
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    rig.play(300, &[]);
    rig.play(300, &reset());
    assert_eq!(rig.controls.controller(CC200), Ok(value(0.75)));
    near(rig.play(300, &[on(0, 60)])[299], level(0.5));
}

/// After a reset the value set is still the controller's: setting it again is no message.
#[test]
fn a_reset_starts_nothing_by_what_the_app_set() {
    let mut rig = Rig::new(ON_LOCC, config(8));
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    near(rig.play(300, &[])[299], level(0.5));
    near(rig.play(300, &reset())[299], 0.0);
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    near(rig.play(300, &[])[299], 0.0);
}

/// A value that has not changed is no message: a `stop_loccN` region whose range the value is
/// already in plays on.
#[test]
fn only_a_changed_value_is_a_message() {
    let text = "<region> sample=c5.wav key=60 amp_veltrack=0 stop_locc200=64 stop_hicc200=127";
    let mut rig = Rig::new(text, config(8));
    rig.controls
        .set_controller(CC200, value(0.75))
        .expect("its own");
    rig.play(300, &[]);
    rig.play(300, &[on(0, 60)]);
    near(rig.play(900, &[])[899], level(0.5));
    rig.controls
        .set_controller(CC200, value(0.8))
        .expect("its own");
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
