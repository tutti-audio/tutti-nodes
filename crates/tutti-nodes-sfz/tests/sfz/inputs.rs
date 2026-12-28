//! The control inputs of the instrument's own controllers.

use tutti_nodes_sfz::{SfzConfig, SfzNode};
use tutti_sfz_file::SourceNumber;
use tutti_units::Normalized;

use crate::controllers::{after_a_ramp, raise, raised};
use crate::support::*;

const CC200: SourceNumber = SourceNumber::new(200);
const CC201: SourceNumber = SourceNumber::new(201);

/// A node of eight voices with a control input for each of `numbers`.
fn with_inputs(text: &str, numbers: &[u16]) -> Rig {
    let config = SfzConfig {
        control_inputs: numbers.iter().copied().map(SourceNumber::new).collect(),
        ..config(8)
    };
    Rig::new(text, config)
}

fn half(_: usize) -> f64 {
    0.5
}

fn one(_: usize) -> f64 {
    1.0
}

/// A step from nothing to the whole range on frame 20 of the run.
fn step_at_20(frame: usize) -> f64 {
    if frame < 20 { 0.0 } else { 1.0 }
}

#[test]
fn a_constant_signal_adds_to_the_knob_and_leaves_it() {
    let mut rig = with_inputs(&raised(0, 5, 60), &[200]);
    knob(&rig.controls, 200).store(Normalized::new(0.25).expect("0 to 1"));
    rig.signals[0].1 = Some(half);
    near(
        after_a_ramp(&mut rig, &[on(0, 60)]),
        level(0.5) * raise(0.75),
    );
    assert_eq!(knob(&rig.controls, 200).load().get(), 0.25);
    // The input gone, the knob alone.
    rig.signals[0].1 = None;
    near(after_a_ramp(&mut rig, &[]), level(0.5) * raise(0.25));
}

#[test]
fn the_sum_of_knob_and_signal_is_kept_in_its_range() {
    let mut rig = with_inputs(&raised(0, 5, 60), &[200]);
    knob(&rig.controls, 200).store(Normalized::new(0.75).expect("0 to 1"));
    rig.signals[0].1 = Some(half);
    near(
        after_a_ramp(&mut rig, &[on(0, 60)]),
        level(0.5) * raise(1.0),
    );
    rig.signals[0].1 = Some(|_| -2.0);
    near(after_a_ramp(&mut rig, &[]), level(0.5));
    // A sample that is not finite moves nothing.
    rig.signals[0].1 = Some(|_| f64::NAN);
    near(after_a_ramp(&mut rig, &[]), level(0.5) * raise(0.75));
}

#[test]
fn the_input_of_a_number_the_file_lacks_does_nothing_until_a_file_has_it() {
    let mut rig = with_inputs(&raised(0, 5, 60), &[201]);
    rig.signals[0].1 = Some(one);
    near(after_a_ramp(&mut rig, &[on(0, 60)]), level(0.5));
    let text = "<region> sample=c3.wav key=62 amp_veltrack=0 volume_oncc201=6";
    rig.controls.set(loaded::<f64>(text));
    near(
        after_a_ramp(&mut rig, &[on(0, 62)]),
        level(0.5) + level(0.3) * raise(1.0),
    );
}

#[test]
fn a_node_has_an_input_for_each_number_of_its_config_and_a_fork_has_them_too() {
    let config = SfzConfig {
        control_inputs: vec![CC201, CC200],
        ..config(8)
    };
    let (node, controls) = SfzNode::new(loaded::<f64>(&raised(0, 5, 60)), config);
    let (first, second) = (node.control_input(CC201), node.control_input(CC200));
    assert!(first.is_some() && second.is_some() && first != second);
    assert_eq!(node.control_input(SourceNumber::new(202)), None);
    let (fork, _) = controls.fork();
    assert_eq!(fork.control_input(CC200), second);
    // The ports are those the node declares, after the level's.
    let rig = Rig::from_node(node, controls);
    let declared: Vec<_> = rig.signals.iter().map(|&(port, _)| port).collect();
    assert_eq!(Some(declared[0]), first);
    assert_eq!(Some(declared[1]), second);
}

#[test]
fn the_signals_of_a_number_listed_twice_add() {
    let mut rig = with_inputs(&raised(0, 5, 60), &[200, 200]);
    rig.signals[0].1 = Some(|_| 0.25);
    rig.signals[1].1 = Some(half);
    near(
        after_a_ramp(&mut rig, &[on(0, 60)]),
        level(0.5) * raise(0.75),
    );
}

/// The file before has its own start of the controller, which the signal moves as it moves the
/// new file's.
#[test]
fn a_signal_moves_the_file_before_from_the_value_it_has() {
    let mut rig = with_inputs(&raised(0, 5, 60), &[200]);
    after_a_ramp(&mut rig, &[on(0, 60)]);
    rig.controls.set(loaded::<f64>(&raised(1, 3, 62)));
    near(after_a_ramp(&mut rig, &[]), level(0.5));
    rig.signals[0].1 = Some(half);
    near(
        after_a_ramp(&mut rig, &[on(0, 62)]),
        level(0.5) * raise(0.5) + level(0.3) * raise(1.0),
    );
}

/// A constant half that starts when controller 200 moves into its upper half.
const ON_LOCC: &str = "<region> sample=c5.wav key=60 amp_veltrack=0 on_locc200=64 on_hicc200=127";

#[test]
fn a_signal_that_moves_wakes_an_idle_node_and_starts_what_it_crosses() {
    let mut rig = with_inputs(ON_LOCC, &[200]);
    rig.honour_idle();
    near(rig.play(600, &[])[599], 0.0);
    rig.signals[0].1 = Some(one);
    near(rig.play(600, &[])[599], level(0.5));
}

/// The signal is read on every 64th frame of the stream, however the stream is cut into blocks:
/// what a step crosses starts there.
#[test]
fn a_step_starts_what_it_crosses_on_the_next_frame_the_inputs_are_read_on() {
    for block in [7, 16, 256] {
        let mut rig = with_inputs(ON_LOCC, &[200]);
        // To frame 640, a multiple of 64.
        rig.play(640, &[]);
        rig.signals[0].1 = Some(step_at_20);
        let heard = rig.play_in(block, 128, &[]);
        let started = heard.iter().position(|&y| y != 0.0);
        assert_eq!(started, Some(64), "in blocks of {block}");
    }
}

/// Within the block it moves in, not only from the block after.
#[test]
fn a_signal_moves_the_voices_of_both_files_within_its_block() {
    let mut rig = with_inputs(&raised(0, 5, 60), &[200]);
    after_a_ramp(&mut rig, &[on(0, 60)]);
    rig.controls.set(loaded::<f64>(&raised(0, 3, 62)));
    after_a_ramp(&mut rig, &[on(0, 62)]);
    rig.signals[0].1 = Some(step_at_20);
    let heard = rig.play_in(512, 512, &[]);
    near(heard[511], (level(0.5) + level(0.3)) * raise(1.0));
}

/// What the signal adds to a new file's controller stands when the file arrives: it is no
/// message, so it crosses nothing.
#[test]
fn a_new_file_under_a_signal_starts_nothing_by_it() {
    let mut rig = with_inputs(&raised(0, 3, 62), &[200]);
    rig.signals[0].1 = Some(one);
    after_a_ramp(&mut rig, &[]);
    rig.controls.set(loaded::<f64>(ON_LOCC));
    near(after_a_ramp(&mut rig, &[]), 0.0);
}

/// A region that sounds only while controller 200 is in its upper half.
const LOCC: &str = "<region> sample=c5.wav key=60 amp_veltrack=0 locc200=64";

/// The input going silent takes away what it added, on a frame the inputs are read on: an idle
/// node is not skipped before that.
#[test]
fn an_input_gone_silent_leaves_the_knob_before_the_node_sleeps() {
    let mut rig = with_inputs(LOCC, &[200]);
    rig.honour_idle();
    rig.signals[0].1 = Some(one);
    rig.play(600, &[]);
    rig.signals[0].1 = None;
    // To frame 1208, which is between two the inputs are read on.
    rig.play(608, &[]);
    near(rig.play(600, &[on(0, 60)])[599], 0.0);
}
