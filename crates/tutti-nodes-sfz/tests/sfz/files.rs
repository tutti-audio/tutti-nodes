//! A change of file: what goes on with the file before and what the new one does.

use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::ops::ControlFlow;
use std::sync::Arc;

use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::NodeRig;
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzNode};
use tutti_sfz_file::{Limits, NoIncludes};
use tutti_ump::Ump;
use tutti_units::{Amplitude, Frame, Normalized};

use crate::support::*;

/// A constant of `tenths` on `key`, with more opcodes.
fn tone(tenths: u8, key: u8, more: &str) -> String {
    format!("<region> sample=c{tenths}.wav key={key} amp_veltrack=0 {more}\n")
}

fn rig(text: &str) -> Rig {
    Rig::new(text, config(8))
}

/// Runs the node's work and a block, which lets the graph free what the work let go of, and
/// checks that `gone` is then the caller's alone.
#[track_caller]
fn assert_released(rig: &mut Rig, gone: &Arc<LoadedSfz<f64>>) {
    rig.serve();
    rig.play(1, &[]);
    rig.serve();
    assert_eq!(Arc::strong_count(gone), 1);
}

/// Sets `text` in the node of `rig`.
fn load(rig: &mut Rig, text: &str) -> Arc<LoadedSfz<f64>> {
    let file = loaded::<f64>(text);
    rig.controls.set(Arc::clone(&file));
    file
}

/// The level at the end of 300 frames given `events`.
fn after(rig: &mut Rig, events: &[Timed<Ump>]) -> f64 {
    rig.play(300, events)[299]
}

fn value(value: f64) -> Normalized {
    Normalized::new(value).expect("0 to 1")
}

#[test]
fn an_instrument_opened_by_its_path_sounds_the_recording_beside_it() {
    let dir = std::env::temp_dir().join(format!("tutti-nodes-sfz-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory");
    let recording = wav(std::iter::repeat_n(0.5, 4800));
    std::fs::write(dir.join("tone.wav"), recording).expect("a recording");
    let text = "<region> sample=tone.wav key=60 amp_veltrack=0";
    std::fs::write(dir.join("tone.sfz"), text).expect("a text");
    let load = LoadSfz::<f64, _>::open(dir.join("tone.sfz")).expect("a load");
    assert_eq!(load.files(), 1);
    let opened = load.run().expect("an instrument");
    std::fs::remove_dir_all(&dir).expect("removed");

    let mut rig = rig("");
    rig.controls.set(opened);
    near(after(&mut rig, &[on(0, 60)]), level(0.5));
}

#[test]
fn a_sounding_note_keeps_its_file_and_a_new_note_takes_the_new_one() {
    let mut rig = rig(&tone(5, 60, ""));
    let first = rig.controls.loaded();
    near(after(&mut rig, &[on(0, 60)]), level(0.5));

    let second = load(&mut rig, &(tone(3, 62, "") + &tone(9, 60, "")));
    assert!(Arc::ptr_eq(&rig.controls.loaded(), &second));
    near(after(&mut rig, &[]), level(0.5));
    near(after(&mut rig, &[on(0, 62)]), level(0.5) + level(0.3));
    rig.serve();
    assert!(Arc::strong_count(&first) > 1, "a voice sounds it");

    near(after(&mut rig, &[off(0, 60)]), level(0.3));
    assert_released(&mut rig, &first);
}

/// The key of the file before lets its release sample sound, and the new file's, whose note it
/// never was, does not.
#[test]
fn a_note_off_reaches_the_file_the_note_was_struck_in() {
    let mut rig = rig(&(tone(5, 60, "") + &tone(2, 60, "trigger=release")));
    after(&mut rig, &[on(0, 60)]);
    load(
        &mut rig,
        &(tone(3, 60, "") + &tone(9, 60, "trigger=release")),
    );
    near(after(&mut rig, &[off(0, 60)]), level(0.2));
}

#[test]
fn a_pedal_keeps_and_releases_the_notes_of_the_file_before() {
    let mut rig = rig(&tone(5, 60, ""));
    after(&mut rig, &[on(0, 60), control(1, 64, 127)]);
    load(&mut rig, &tone(3, 62, ""));
    near(after(&mut rig, &[off(0, 60)]), level(0.5));
    near(after(&mut rig, &[control(0, 64, 0)]), 0.0);
}

/// All Notes Off and All Sound Off reach both files.
#[test]
fn the_channel_mode_messages_reach_both_files() {
    for number in [123, 120] {
        let mut rig = rig(&tone(5, 60, ""));
        after(&mut rig, &[on(0, 60)]);
        load(&mut rig, &tone(3, 62, ""));
        near(after(&mut rig, &[on(0, 62)]), level(0.5) + level(0.3));
        near(after(&mut rig, &[control(0, number, 0)]), 0.0);
    }
}

/// The file before is stopped by a controller as it asks and starts nothing by one.
#[test]
fn a_controller_starts_nothing_of_the_file_before() {
    let text = tone(5, 60, "stop_locc20=127") + &tone(2, 61, "on_locc21=127") + &tone(1, 63, "");
    let mut rig = rig(&text);
    after(&mut rig, &[on(0, 60), on(0, 63)]);
    load(&mut rig, &tone(3, 62, "on_locc21=127"));
    let struck = after(&mut rig, &[control(0, 21, 127)]);
    near(struck, level(0.5) + level(0.1) + level(0.3));
    near(
        after(&mut rig, &[control(0, 20, 127)]),
        level(0.1) + level(0.3),
    );
}

#[test]
fn a_third_file_cuts_the_voices_of_the_first() {
    let mut rig = rig(&tone(5, 60, ""));
    let first = rig.controls.loaded();
    after(&mut rig, &[on(0, 60)]);
    load(&mut rig, &tone(3, 62, ""));
    near(after(&mut rig, &[on(0, 62)]), level(0.5) + level(0.3));
    load(&mut rig, &tone(1, 64, ""));
    let out = rig.play(300, &[]);
    // Half way through the 64 frames of the fade, and past them.
    near(out[32], 0.5 * level(0.5) + level(0.3));
    near(out[64], level(0.3));
    assert_released(&mut rig, &first);
}

/// A file no voice sounds does not take the place of the one before.
#[test]
fn a_file_without_voices_does_not_cut_the_one_before() {
    let mut rig = rig(&tone(5, 60, ""));
    after(&mut rig, &[on(0, 60)]);
    load(&mut rig, &tone(3, 62, ""));
    after(&mut rig, &[]);
    rig.serve();
    load(&mut rig, &tone(1, 64, ""));
    near(after(&mut rig, &[on(0, 64)]), level(0.5) + level(0.1));
}

#[test]
fn a_file_set_before_the_node_has_run_waits() {
    let mut rig = rig(&tone(5, 60, ""));
    load(&mut rig, &tone(3, 60, ""));
    let second = load(&mut rig, &tone(2, 60, ""));
    let third = loaded::<f64>(&tone(1, 60, ""));
    let set = rig.controls.set(Arc::clone(&third));
    // The third took the second's place while it waited, and nothing else keeps it.
    assert_eq!(Arc::strong_count(&second), 1);
    near(after(&mut rig, &[]), 0.0);
    assert!(!rig.controls.running().generation.has_reached(set));
    rig.serve();
    near(after(&mut rig, &[on(0, 60)]), level(0.1));
    assert!(rig.controls.running().generation.has_reached(set));
}

/// A file is running once a block ran on it, not when the node is prepared to.
#[test]
fn a_file_set_before_prepare_runs_with_the_first_block() {
    let (mut node, controls) = SfzNode::new(loaded::<f64>(&tone(1, 60, "")), config(8));
    let set = controls.set(loaded::<f64>(&tone(3, 60, "")));
    let mut rig = Rig::over(&mut node, controls);
    assert!(!rig.controls.running().generation.has_reached(set));

    rig.jump_to(1_000);
    near(after(&mut rig, &[on(0, 60)]), level(0.3));
    let running = rig.controls.running();
    assert!(running.generation.has_reached(set));
    assert_eq!(running.since, Frame::new(1_000));

    // Prepared again, the same file is running since the same frame.
    let Rig { controls, rig, .. } = rig;
    drop(rig);
    let mut rig = Rig::over(&mut node, controls);
    rig.jump_to(5_000);
    rig.play(300, &[]);
    assert_eq!(rig.controls.running(), running);
}

/// A controller a message has set keeps its value; one no message has set takes the new file's,
/// for the new file's notes only.
#[test]
fn channel_controllers_keep_what_messages_said() {
    let voice = |tenths, key| tone(tenths, key, "amplitude_oncc20=100 amplitude_oncc21=100");
    let file = |cc20: u8, cc21: u8, voice: String| {
        format!("<control> set_cc20={cc20} set_cc21={cc21}\n{voice}")
    };
    let mut rig = rig(&file(127, 127, voice(5, 60)));
    let part = |value: u8| f64::from(value) / 127.0;
    after(&mut rig, &[on(0, 60), control(1, 20, 64)]);
    load(&mut rig, &file(0, 32, voice(3, 62)));
    // The sounding note is as it was: its file's value of 21.
    near(after(&mut rig, &[]), level(0.5) * part(64));
    near(
        after(&mut rig, &[on(0, 62)]),
        level(0.5) * part(64) + level(0.3) * part(64) * part(32),
    );
}

/// A voice of one file is not a voice of the other: no limit, group, release or stop of the new
/// file finds it.
#[test]
fn the_new_files_orders_leave_the_voices_of_the_one_before() {
    let both = level(0.5) + level(0.3);
    let cases: [(&str, &[Timed<Ump>], f64); 4] = [
        ("polyphony=1", &[on(0, 62)], both),
        ("group=1 off_by=1", &[on(0, 62)], both),
        ("", &[on(0, 62), off(100, 62)], level(0.5)),
        ("stop_locc20=127", &[control(0, 20, 127)], level(0.5)),
    ];
    for (more, events, wanted) in cases {
        let mut rig = rig(&tone(5, 60, ""));
        after(&mut rig, &[on(0, 60)]);
        load(&mut rig, &tone(3, 62, more));
        near(after(&mut rig, events), wanted);
    }
}

/// The release of a note of the new file finds its own note ended, although a note of the file
/// before still sounds.
#[test]
fn a_release_region_asks_after_its_own_files_voices() {
    let mut rig = rig(&tone(5, 60, ""));
    after(&mut rig, &[on(0, 60)]);
    load(
        &mut rig,
        &(tone(3, 62, "end=100") + &tone(9, 62, "trigger=release")),
    );
    after(&mut rig, &[on(0, 62)]);
    near(after(&mut rig, &[off(0, 62)]), level(0.5));
}

#[test]
fn own_controllers_go_to_the_new_file() {
    let file = |initial: &str, tenths, key| {
        format!("<control> set_hdcc200={initial}\n") + &tone(tenths, key, "amplitude_oncc200=100")
    };
    let mut rig = rig(&file("1", 5, 60));
    // Not set by the app: each file has its own.
    after(&mut rig, &[on(0, 60)]);
    load(&mut rig, &file("0.25", 3, 62));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.25));
    near(
        after(&mut rig, &[on(0, 62)]),
        level(0.5) + level(0.3) * 0.25,
    );
    // Set: it reaches the new file's voice. The file before had it move to a new start, and
    // follows it no longer.
    knob(&rig.controls, 200).store(value(0.5));
    near(rig.play(600, &[])[599], level(0.5) + level(0.3) * 0.5);
    // And the next file starts at it.
    rig.play(300, &[control(0, 120, 0)]);
    load(&mut rig, &file("1", 2, 64));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.5));
    near(after(&mut rig, &[on(0, 64)]), level(0.2) * 0.5);
}

#[test]
fn a_reset_ends_the_file_before() {
    let mut rig = rig(&tone(5, 60, ""));
    let first = rig.controls.loaded();
    after(&mut rig, &[on(0, 60)]);
    load(&mut rig, &tone(3, 60, ""));
    near(after(&mut rig, &[system_reset(0)]), 0.0);
    assert_released(&mut rig, &first);
    near(after(&mut rig, &[on(0, 60)]), level(0.3));
}

/// A node that sleeps takes a load, so that the file before comes back.
#[test]
fn a_load_wakes_an_idle_node() {
    let mut rig = rig(&tone(5, 60, ""));
    let first = rig.controls.loaded();
    rig.honour_idle();
    after(&mut rig, &[]);
    load(&mut rig, &tone(3, 60, ""));
    after(&mut rig, &[]);
    assert_released(&mut rig, &first);
}

#[test]
fn a_fork_has_the_file_the_level_and_the_set_controllers() {
    let text = tone(3, 60, "amplitude_oncc200=100");
    let mut rig = rig(&tone(5, 60, ""));
    after(&mut rig, &[on(0, 60)]);
    let second = load(&mut rig, &text);
    knob(&rig.controls, 200).store(value(0.5));
    rig.controls.level.store(Amplitude::clamped(0.5));

    let (node, controls) = rig.controls.fork();
    assert!(Arc::ptr_eq(&controls.loaded(), &second));
    assert_eq!(knob(&controls, 200).load(), value(0.5));
    let mut fork = Rig::from_node(node, controls);
    // It has heard no message.
    near(after(&mut fork, &[]), 0.0);
    near(after(&mut fork, &[on(0, 60)]), level(0.3) * 0.25);

    // The two are apart from here on.
    fork.controls.level.store(Amplitude::UNITY);
    knob(&fork.controls, 200).store(value(1.0));
    assert_eq!(knob(&rig.controls, 200).load(), value(0.5));
    assert_eq!(rig.controls.level.load(), Amplitude::clamped(0.5));
}

/// Each file before is as its own file and the messages had it, not as the one before that did.
#[test]
fn the_file_before_has_its_own_controller_values() {
    let file = |cc21: u8, tenths, key| {
        format!("<control> set_cc21={cc21}\n") + &tone(tenths, key, "amplitude_oncc21=100")
    };
    let part = |value: u8| f64::from(value) / 127.0;
    let mut rig = rig(&file(127, 5, 60));
    after(&mut rig, &[]);
    load(&mut rig, &file(32, 3, 62));
    near(after(&mut rig, &[on(0, 62)]), level(0.3) * part(32));
    load(&mut rig, &file(127, 2, 64));
    near(after(&mut rig, &[]), level(0.3) * part(32));
}

/// After a reset nothing reaches the file before, within the same block either.
#[test]
fn a_reset_and_a_note_off_in_one_block_sound_nothing_of_the_file_before() {
    let text = tone(5, 60, "") + &tone(2, 60, "trigger=release rt_dead=on");
    let mut rig = rig(&text);
    after(&mut rig, &[on(0, 60)]);
    load(&mut rig, &tone(3, 62, ""));
    let events = [system_reset(0), off(1, 60)];
    // In the block of the two messages.
    near(rig.play(300, &events)[200], 0.0);
}

/// A node has one processor at a time, and each starts with the instrument unplayed.
#[test]
fn a_new_processor_starts_the_instrument_unplayed() {
    let text =
        tone(5, 60, "seq_length=2 seq_position=1") + &tone(3, 60, "seq_length=2 seq_position=2");
    let (mut node, controls) = SfzNode::new(loaded::<f64>(&text), config(8));
    let mut first = Rig::over(&mut node, controls);
    near(after(&mut first, &[on(0, 60), off(299, 60)]), level(0.5));
    assert!(NodeRig::prepare(&mut node, RenderConfig::default()).is_err());
    let Rig { controls, rig, .. } = first;
    drop(rig);
    let mut second = Rig::over(&mut node, controls);
    near(after(&mut second, &[on(0, 60)]), level(0.5));
}

/// A fixed series of numbers (xorshift), one for each seed.
struct Series(u64);

impl Series {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

/// The keys the files of the series have regions on.
const KEYS: [u8; 3] = [60, 62, 64];

/// A file whose every voice comes and goes over at least 64 frames: an attack of 240 frames, a
/// release of 2400, and a release sample.
fn smooth(tenths: u8) -> String {
    let envelope = "ampeg_attack=0.005 ampeg_release=0.05";
    KEYS.iter()
        .map(|&key| tone(tenths, key, envelope))
        .chain([tone(tenths, 62, &format!("trigger=release {envelope}"))])
        .collect()
}

/// Over series of loads, notes, pedals, cuts and jumps of the output frame, no sample is far
/// from the one before it: the quietest voice here is a level of 0.22, and the steepest the sum
/// of the voices moves is all of them in a fade of 64 frames, under 0.06 a frame.
#[test]
fn a_change_of_file_puts_no_step_in_the_output() {
    let files: Vec<_> = (5..9).map(|t| loaded::<f64>(&smooth(t))).collect();
    let (mut loads, mut sounded) = (0, 0.0_f64);
    for seed in 1..=12_u64 {
        let mut series = Series(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (node, controls) = SfzNode::new(Arc::clone(&files[0]), config(6));
        let mut rig = Rig::from_node(node, controls);
        let (mut before, mut frame) = (0.0, 0);
        for run in 0..300 {
            match series.below(8) {
                0 => {
                    let file = &files[series.below(4) as usize];
                    rig.controls.set(Arc::clone(file));
                    loads += 1;
                }
                1 => rig.serve(),
                2 => rig.jump_to(series.below(1_000_000)),
                _ => {}
            }
            let length = 1 + series.below(400) as usize;
            let at = series.below(length as u64);
            let key = KEYS[series.below(3) as usize];
            let event = match series.below(10) {
                0..=3 => on(at, key),
                4..=6 => off(at, key),
                7 => control(at, 64, if series.below(2) == 0 { 0 } else { 127 }),
                8 if series.below(4) == 0 => control(at, 120, 0),
                _ => control(at, 123, 0),
            };
            let block = 1 + series.below(256) as usize;
            for sample in rig.play_in(block, length, &[event]) {
                assert!(
                    (sample - before).abs() < 0.06,
                    "{before} to {sample} at frame {frame} of seed {seed}, run {run}"
                );
                before = sample;
                sounded = sounded.max(sample.abs());
                frame += 1;
            }
        }
    }
    assert!(loads > 100 && sounded > 0.5, "{loads} loads, {sounded}");
}

#[test]
fn a_load_in_steps_counts_its_files_and_ends_as_one_that_is_run() {
    let missing = "<region> sample=none.wav key=64\n";
    let text = tone(5, 60, "") + &tone(5, 61, "") + &tone(3, 62, "") + missing;
    let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
        .expect("a text that parses");
    let mut load = LoadSfz::<f64, _>::new(sfz, Files);
    assert_eq!((load.files(), load.files_read()), (3, 0));
    let mut read = 0;
    while load.step().expect("a load that goes on").is_continue() {
        assert!(load.files_read() <= read + 1, "one file a step");
        read = load.files_read();
    }
    assert_eq!(read, 3);
    assert_eq!(load.step().expect("the same"), ControlFlow::Break(()));
    let loaded = load.run().expect("an instrument");
    assert_eq!((loaded.bank().len(), loaded.bank().skipped().len()), (4, 1));

    let mut rig = rig(&tone(9, 60, ""));
    rig.controls.set(loaded);
    near(after(&mut rig, &[on(0, 62)]), level(0.3));
}

/// Three files, so five shares: the files, finishing the bank and the tables. The step that reads
/// the last file finishes the bank.
#[test]
fn a_load_tells_its_progress() {
    let text = tone(5, 60, "") + &tone(3, 62, "") + "<region> sample=none.wav key=64\n";
    let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
        .expect("a text that parses");
    let mut load = LoadSfz::<f64, _>::new(sfz, Files);
    let mut seen = vec![load.progress()];
    while load.step().expect("a load that goes on").is_continue() {
        seen.push(load.progress());
    }
    seen.push(load.progress());
    assert_eq!(seen, [0.0, 0.2, 0.4, 0.8, 1.0]);
}

#[test]
fn an_instrument_equals_itself_and_no_other_load_of_the_same_text() {
    let load = || {
        let text = tone(5, 60, "");
        let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
            .expect("a text that parses");
        LoadSfz::<f64, _>::new(sfz, Files).run().expect("loaded")
    };
    let (one, other) = (load(), load());
    assert!(one == Arc::clone(&one));
    assert!(one != other);
    let hashed =
        |loaded: &LoadedSfz<f64>| BuildHasherDefault::<DefaultHasher>::default().hash_one(loaded);
    let before = hashed(&one);
    assert_ne!(before, hashed(&other));
    // The same instrument wherever it is moved.
    let moved = Box::new(Arc::into_inner(one).expect("the only handle"));
    assert_eq!(hashed(&moved), before);
}
