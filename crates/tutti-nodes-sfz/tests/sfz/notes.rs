//! Which voices a message starts, releases and turns off, and how many there are.

use tutti_units::Losses;

use crate::support::*;

/// A region of the constant `tenths`, its velocity not heard, with `more`.
fn region(tenths: u8, more: &str) -> String {
    format!("<region> sample=c{tenths}.wav amp_veltrack=0 {more}\n")
}

/// The value the node holds once a voice's gain has arrived.
fn steady(rig: &mut Rig, events: &[tutti_events::Timed<tutti_ump::Ump>]) -> f64 {
    rig.play(128, events)[127]
}

#[test]
fn a_note_sounds_from_the_frame_of_its_event() {
    let mut rig = Rig::new(&region(5, "key=60"), config(8));
    let out = rig.play(1_000, &[on(100, 60), off(600, 60)]);
    assert!(out[..100].iter().all(|&y| y == 0.0));
    assert!(out[100..600].iter().all(|&y| (y - level(0.5)).abs() < 1e-6));
    // The default release is 1 ms, 48 frames.
    assert!(out[700..].iter().all(|&y| y == 0.0));
    assert_eq!(rig.controls.readings.sounding.get(), 0);
}

#[test]
fn a_round_robin_goes_round() {
    let text = [1, 2, 3]
        .map(|n| region(n, &format!("key=60 seq_length=3 seq_position={n}")))
        .concat();
    let mut rig = Rig::new(&text, config(8));
    for tenths in [0.1, 0.2, 0.3, 0.1] {
        near(steady(&mut rig, &[on(0, 60)]), level(tenths));
        near(steady(&mut rig, &[off(0, 60)]), 0.0);
    }
}

/// `off_mode=time` with `off_curve=-1` is a straight fall over `off_time`.
#[test]
fn a_group_turned_off_falls_over_its_off_time() {
    let text = region(
        5,
        "key=60 group=1 off_by=2 off_mode=time off_time=0.01 off_curve=-1",
    ) + &region(0, "key=62 group=2");
    let mut rig = Rig::new(&text, config(8));
    let out = rig.play(1_000, &[on(0, 60), on(200, 62)]);
    near(out[199], level(0.5));
    for k in [0, 119, 239, 479] {
        near(out[200 + k], level(0.5) * (1.0 - (k + 1) as f64 / 480.0));
    }
    assert_eq!(out[700], 0.0);
}

/// `rt_decay` takes its decibels from a release region for each second the key was down.
#[test]
fn a_release_region_is_quieter_the_longer_the_key_was_down() {
    let text = region(0, "key=60") + &region(5, "key=60 trigger=release rt_decay=6");
    let mut rig = Rig::new(&text, config(8));
    let out = rig.play(25_000, &[on(0, 60), off(24_000, 60)]);
    assert!(out[..24_000].iter().all(|&y| y == 0.0));
    near(out[24_200], level(0.5) * 10.0_f64.powf(-3.0 / 20.0));
}

#[test]
fn a_pedal_keeps_a_note_and_lets_it_go() {
    let mut rig = Rig::new(&region(5, "key=60"), config(8));
    let out = rig.play(
        1_000,
        &[
            control(0, 64, 127),
            on(0, 60),
            off(200, 60),
            control(600, 64, 0),
        ],
    );
    near(out[599], level(0.5));
    assert_eq!(out[700], 0.0);
}

/// `opcodes/sw_last` and `opcodes/sw_default`.
#[test]
fn a_key_switch_chooses_the_region() {
    let switches = |default: &str| {
        format!("<global> sw_lokey=24 sw_hikey=25 {default}\n")
            + &region(2, "key=60 sw_last=24")
            + &region(3, "key=60 sw_last=25")
    };
    let mut silent = Rig::new(&switches(""), config(8));
    near(steady(&mut silent, &[on(0, 60)]), 0.0);
    near(
        steady(&mut silent, &[off(0, 60), on(1, 25), on(2, 60)]),
        level(0.3),
    );
    let mut defaulted = Rig::new(&switches("sw_default=24"), config(8));
    near(steady(&mut defaulted, &[on(0, 60)]), level(0.2));
}

#[test]
fn a_region_of_a_message_past_the_voices_is_counted() {
    let text = region(1, "key=60") + &region(1, "key=60") + &region(1, "key=60");
    let mut rig = Rig::new(&text, config(2));
    near(steady(&mut rig, &[on(0, 60)]), 2.0 * level(0.1));
    assert_eq!(rig.controls.readings.sounding.get(), 2);
    assert_eq!(rig.controls.readings.unvoiced.get(), Losses::refused(1));
    assert_eq!(rig.controls.readings.stolen.get(), Losses::evicted(0));
}

/// The strikes of a message past the node's voices are as if the file did not have their
/// regions: the group of one turns nothing off. The voice from before is taken for the
/// message's two, and cut, where its group would have left it fading for 10 s.
#[test]
fn a_strike_past_the_voices_turns_nothing_off() {
    let text = region(5, "key=60 off_by=9 off_mode=time off_time=10")
        + &region(0, "key=70")
        + &region(0, "key=70")
        + &region(0, "key=70 group=9");
    let mut rig = Rig::new(&text, config(2));
    steady(&mut rig, &[on(0, 60)]);
    near(rig.play(256, &[on(0, 70)])[255], 0.0);
    assert_eq!(rig.controls.readings.unvoiced.get(), Losses::refused(1));
    assert_eq!(rig.controls.readings.stolen.get(), Losses::evicted(1));

    // With room, the same group turns the note off, over its own time.
    let mut roomy = Rig::new(&text, config(8));
    steady(&mut roomy, &[on(0, 60)]);
    assert!(roomy.play(256, &[on(0, 70)])[255] > 0.1);
    assert_eq!(roomy.controls.readings.unvoiced.get(), Losses::refused(0));
}

/// A voice turned off no longer counts, so the region that turned it off has a voice.
#[test]
fn a_voice_turned_off_leaves_room() {
    let text = region(5, "key=60 group=1 off_by=1 off_mode=time off_time=0.1");
    let mut rig = Rig::new(&text, config(1));
    steady(&mut rig, &[on(0, 60)]);
    rig.play(64, &[off(0, 60), on(1, 60)]);
    assert_eq!(rig.controls.readings.unvoiced.get(), Losses::refused(0));
    assert_eq!(rig.controls.readings.sounding.get(), 2);
}
