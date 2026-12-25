//! What a jump of the graph's output timeline does to the times between messages: a latency
//! change moves the output frame, and the node reads it as it is.

use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::{Group, Message};

use crate::support::*;

fn tone(tenths: u8, more: &str) -> String {
    format!("<region> sample=c{tenths}.wav amp_veltrack=0 {more}\n")
}

/// A key down for half a second and then released, with the timeline moved from frame 24 000 to
/// `to` in between: the release region's level.
fn released_after_a_jump(to: u64) -> f64 {
    let text = tone(0, "key=60") + &tone(5, "key=60 trigger=release rt_decay=6");
    let mut rig = Rig::new(&text, config(8));
    rig.play(24_000, &[on(0, 60)]);
    rig.jump_to(to);
    rig.play(300, &[off(0, 60)])[299]
}

/// `rt_decay` is for each second between the two output frames.
#[test]
fn rt_decay_reads_the_jumped_time() {
    let decayed = |seconds: f64| level(0.5) * 10.0_f64.powf(-6.0 * seconds / 20.0);
    near(released_after_a_jump(24_000), decayed(0.5));
    near(released_after_a_jump(72_000), decayed(1.5));
    near(released_after_a_jump(12_000), decayed(0.25));
    // Back past the note: no time, and nothing taken.
    near(released_after_a_jump(0), decayed(0.0));
}

/// `lotimer` asks that long since the group last started a region.
#[test]
fn a_timer_reads_the_jumped_time() {
    let text = tone(5, "key=60 lotimer=1");
    let second = |to: u64| {
        let mut rig = Rig::new(&text, config(8));
        rig.jump_to(96_000);
        // The first note starts the region: with nothing started yet, a timer is met.
        rig.play(300, &[on(0, 60), off(100, 60)]);
        rig.jump_to(to);
        rig.play(300, &[on(0, 60)])[299]
    };
    near(second(96_300), 0.0);
    near(second(144_300), level(0.5));
    near(second(0), 0.0);
}

/// The Active Sensing timeout is an instant of the timeline: a jump forward past it releases at
/// once, a jump back puts it off.
#[test]
fn the_active_sensing_timeout_is_of_the_jumped_time() {
    let sensing = system::Message::RealTime(RealTime::ActiveSensing);
    let sensing = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, sensing).into());
    let started = || {
        let mut rig = Rig::new(&tone(5, "key=60"), config(8));
        rig.jump_to(48_000);
        rig.play(300, &[sensing, on(1, 60)]);
        rig
    };
    let mut forward = started();
    forward.jump_to(96_000);
    near(forward.play(300, &[])[299], 0.0);
    let mut back = started();
    back.jump_to(0);
    near(back.play(17_000, &[])[16_999], level(0.5));
}
