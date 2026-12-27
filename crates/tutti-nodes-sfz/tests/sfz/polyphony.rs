//! The file's polyphony limits, and which voice a new one takes when the node has none left.

use tutti_events::Timed;
use tutti_nodes_sfz::CUT_FADE;
use tutti_ump::Ump;
use tutti_units::Losses;

use crate::support::*;

/// A region of the constant `tenths`, its velocity not heard, with `more`.
fn region(tenths: u8, more: &str) -> String {
    format!("<region> sample=c{tenths}.wav amp_veltrack=0 {more}\n")
}

/// The value once a block of `events` is 256 frames old, past every turn-off's fade.
fn after(rig: &mut Rig, events: &[Timed<Ump>]) -> f64 {
    rig.play(512, events)[511]
}

/// The value after the keys, each a message of its own.
fn played(text: &str, voices: usize, keys: &[u8]) -> (Rig, f64) {
    let mut rig = Rig::new(text, config(voices));
    let mut value = 0.0;
    for &key in keys {
        value = after(&mut rig, &[on(0, key)]);
    }
    (rig, value)
}

/// `opcodes/polyphony`, its crash cymbal: four voices.
#[test]
fn a_group_sounds_no_more_than_its_polyphony() {
    let text = "<group> group=1 polyphony=4\n".to_owned() + &region(1, "key=49");
    let (rig, value) = played(&text, 8, &[49; 6]);
    near(value, 4.0 * level(0.1));
    assert_eq!(rig.controls.readings.sounding.get(), 4);
    assert_eq!(rig.controls.readings.stolen.get(), Losses::evicted(0));
}

/// `opcodes/polyphony`, its ride: the bow and the bell share one limit.
#[test]
fn two_keys_share_their_groups_polyphony() {
    let text =
        "<group> group=2 polyphony=1\n".to_owned() + &region(2, "key=51") + &region(3, "key=53");
    near(played(&text, 8, &[51, 53]).1, level(0.3));
}

/// `opcodes/polyphony`: `legato_high`, `legato_last` and `legato_low`.
#[test]
fn a_legato_limit_keeps_the_note_it_names() {
    for (limit, rising, falling) in [
        ("legato_low", 0.2, 0.2),
        ("legato_high", 0.3, 0.3),
        ("legato_last", 0.3, 0.2),
    ] {
        let text = format!("<group> group=1 polyphony={limit}\n")
            + &region(2, "key=60")
            + &region(3, "key=62");
        near(played(&text, 8, &[60, 62]).1, level(rising));
        near(played(&text, 8, &[62, 60]).1, level(falling));
    }
}

/// `opcodes/note_selfmask`: on, a new note turns off the ones at or below its velocity; off,
/// any.
#[test]
fn a_note_masks_the_softer_ones_of_its_key() {
    let layers = |selfmask: &str| {
        let group = format!("<group> note_polyphony=1 {selfmask}\n");
        group + &region(2, "key=60 hivel=63") + &region(3, "key=60 lovel=64")
    };
    let value = |text: &str, first: u8, second: u8| {
        let mut rig = Rig::new(text, config(8));
        after(&mut rig, &[struck(0, 60, first)]);
        after(&mut rig, &[struck(0, 60, second)])
    };
    near(value(&layers(""), 30, 100), level(0.3));
    near(value(&layers(""), 100, 30), level(0.3) + level(0.2));
    near(value(&layers("note_selfmask=off"), 100, 30), level(0.2));
}

#[test]
fn a_polyphony_of_none_starts_nothing_and_loses_nothing() {
    let text = region(2, "key=60 group=1 polyphony=0");
    let (rig, value) = played(&text, 8, &[60]);
    near(value, 0.0);
    assert_eq!(rig.controls.readings.unvoiced.get(), Losses::refused(0));
}

/// The layers of one note count against each other.
#[test]
fn the_voices_of_one_message_count_against_each_other() {
    let text = "<group> polyphony=1\n".to_owned() + &region(2, "key=60") + &region(3, "key=60");
    let (rig, value) = played(&text, 8, &[60]);
    near(value, level(0.3));
    assert_eq!(rig.controls.readings.sounding.get(), 1);
}

/// A voice the new one's `group` turns off does not count against the limit they share.
#[test]
fn a_voice_turned_off_counts_against_no_limit() {
    let text = "<global> polyphony=2\n".to_owned()
        + &region(5, "key=60 group=1 off_by=5")
        + &region(2, "key=61 group=2")
        + &region(3, "key=62 group=5");
    near(played(&text, 8, &[61, 60, 62]).1, level(0.2) + level(0.3));
}

/// A note a limit keeps from starting turns nothing off.
#[test]
fn a_note_a_limit_refuses_turns_nothing_off() {
    let text = region(2, "key=65 off_by=9")
        + "<group> group=9 polyphony=legato_low\n"
        + &region(3, "key=60")
        + &region(4, "key=62");
    near(played(&text, 8, &[60, 65, 62]).1, level(0.3) + level(0.2));
}

/// The strikes past the node's voices count against no limit.
#[test]
fn a_strike_past_the_voices_counts_against_no_limit() {
    let text = region(3, "key=70 group=7")
        + &region(0, "key=70")
        + &region(4, "key=70 group=7 note_polyphony=1");
    near(played(&text, 2, &[70]).1, level(0.3));
    near(played(&text, 8, &[70]).1, level(0.4));
}

#[test]
fn the_oldest_voice_is_taken_and_cut() {
    let text = region(5, "key=60") + &region(3, "key=61") + &region(0, "key=62");
    let (mut rig, value) = played(&text, 2, &[60, 61]);
    near(value, level(0.5) + level(0.3));
    let out = rig.play(300, &[on(100, 62)]);
    let fade = CUT_FADE.get();
    for k in [0, fade / 2, fade - 1] {
        let left = (fade - k) as f64 / fade as f64;
        near(out[100 + k], level(0.3) + level(0.5) * left);
    }
    near(out[299], level(0.3));
    assert_eq!(rig.controls.readings.stolen.get(), Losses::evicted(1));
    assert_eq!(rig.controls.readings.unvoiced.get(), Losses::refused(0));
}

#[test]
fn the_quietest_voice_is_taken_before_an_older_one() {
    let text = region(5, "key=60") + &region(5, "key=61 volume=-20") + &region(2, "key=62");
    near(played(&text, 2, &[60, 61, 62]).1, level(0.5) + level(0.2));
}

#[test]
fn a_released_voice_is_taken_before_a_quieter_one() {
    let text = region(5, "key=60 ampeg_release=10")
        + &region(5, "key=61 volume=-20")
        + &region(2, "key=62");
    let mut rig = Rig::new(&text, config(2));
    after(&mut rig, &[on(0, 60), on(1, 61)]);
    after(&mut rig, &[off(0, 60)]);
    near(after(&mut rig, &[on(0, 62)]), level(0.5) * 0.1 + level(0.2));
}

/// The voices of one message take those of earlier ones, never each other.
#[test]
fn a_message_takes_only_earlier_voices() {
    let text = region(5, "key=60") + &region(2, "key=62") + &region(3, "key=62");
    let (rig, value) = played(&text, 2, &[60, 62]);
    near(value, level(0.2) + level(0.3));
    assert_eq!(rig.controls.readings.stolen.get(), Losses::evicted(1));
}

/// 16 voices are made for those turned off; past them one of the fading is cut short.
#[test]
fn a_fading_voice_is_cut_short_when_every_spare_one_fades() {
    let text = region(1, "key=60 group=1 off_by=1 off_mode=time off_time=10");
    let (rig, _) = played(&text, 1, &[60; 20]);
    assert_eq!(rig.controls.readings.sounding.get(), 17);
    assert_eq!(rig.controls.readings.stolen.get(), Losses::evicted(3));
    assert_eq!(rig.controls.readings.unvoiced.get(), Losses::refused(0));
}
