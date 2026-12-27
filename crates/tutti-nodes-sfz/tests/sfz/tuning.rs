//! The pitch the device adds to a voice, read off the ramp: a note a whole tone up reads its
//! file 2^(200/1200) times as fast. Every figure is in cents, worked from the message and the
//! region's `pitch_keytrack`.

use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_midi1::U14;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::system::{self, RealTime};
use tutti_nodes_sfz::{Modes, SfzConfig, SfzNode};
use tutti_ump::midi2::{
    Attribute, BendValue, ChannelVoice, ControlValue, PerNoteManagement, Pitch,
    RegisteredPerNoteController, Velocity,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::{Group, Message, Ump};
use tutti_units::Semitones;
use tutti_universal_sysex::tuning::KeyTable;

use crate::support::*;

/// A region of every key that reads the ramp as it is at key 60.
fn keyed(opcodes: &str) -> Rig {
    let text = format!(
        "<region> sample=ramp.wav lokey=0 hikey=127 pitch_keycenter=60 amp_veltrack=0 {opcodes}"
    );
    Rig::new(&text, config(8))
}

/// How far from its file's own pitch the one voice of `rig` sounds, over 2000 frames that
/// start with `events`.
fn cents(rig: &mut Rig, events: &[Timed<Ump>]) -> f64 {
    let out = rig.play(2_000, events);
    let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
    1_200.0 * rate.log2()
}

#[track_caller]
fn is(got: f64, wanted: f64) {
    assert!((got - wanted).abs() < 0.05, "{got} cents for {wanted}");
}

/// MIDI Tuning's real-time Single Note Tuning Change of program 0: `key` sounds as `semitone`.
fn retune(key: u8, semitone: u8) -> Vec<Timed<Ump>> {
    sysex(
        0,
        &[
            0xF0, 0x7F, 0x7F, 0x08, 0x02, 0, 1, key, semitone, 0, 0, 0xF7,
        ],
    )
}

/// Device Control's Master Coarse Tuning, `semitones` up.
fn master(semitones: u8) -> Vec<Timed<Ump>> {
    sysex(
        0,
        &[0xF0, 0x7F, 0x7F, 0x04, 0x04, 0, 0x40 + semitones, 0xF7],
    )
}

/// The registered parameter `number` of bank 0 set to `msb`.
fn rpn(number: u8, msb: u8) -> [Timed<Ump>; 3] {
    [
        control(0, 101, 0),
        control(0, 100, number),
        control(0, 6, msb),
    ]
}

fn told(key: u8, semitone: u32) -> Timed<Ump> {
    voice(
        0,
        ChannelVoice::RegisteredPerNoteController {
            note: note(key),
            controller: MaybeReserved::Value(RegisteredPerNoteController::Pitch7_25),
            value: ControlValue::new(semitone << 25),
        },
    )
}

/// A Note On of `key` whose Pitch 7.9 attribute is `semitone`.
fn pitched(frame: u64, key: u8, semitone: u16) -> Timed<Ump> {
    voice(
        frame,
        ChannelVoice::NoteOn {
            note: note(key),
            velocity: Velocity::CENTER,
            attribute: Attribute::Pitch7_9(Pitch::from_q7_9(semitone << 9)),
        },
    )
}

/// A quarter of the word above the centre, of the 48 semitones a Per-Note Pitch Bend reaches.
fn bent_an_octave(key: u8) -> Timed<Ump> {
    voice(
        0,
        ChannelVoice::PerNotePitchBend {
            note: note(key),
            value: BendValue::new(0xA000_0000),
        },
    )
}

fn note(key: u8) -> NoteNumber {
    NoteNumber::new(key).expect("a key")
}

fn then(mut first: Vec<Timed<Ump>>, last: Timed<Ump>) -> Vec<Timed<Ump>> {
    first.push(last);
    first
}

/// A tuned key is still a key: it goes through `pitch_keytrack`.
#[test]
fn a_tuned_key_goes_through_keytracking() {
    for (keytrack, wanted) in [(100, 200.0), (50, 100.0), (0, 0.0)] {
        let mut rig = keyed(&format!("pitch_keytrack={keytrack}"));
        is(cents(&mut rig, &then(retune(60, 62), on(0, 60))), wanted);
    }
    // And for a MIDI 1.0 note.
    let mut rig = keyed("");
    is(
        cents(&mut rig, &then(retune(60, 62), struck(0, 60, 100))),
        200.0,
    );
}

/// A retune moves the note that sounds, and a System Reset gives the keys their own pitches
/// back.
#[test]
fn a_retune_moves_a_sounding_note() {
    let mut rig = keyed("");
    is(cents(&mut rig, &[on(0, 60)]), 0.0);
    is(cents(&mut rig, &retune(60, 62)), 200.0);

    let message = system::Message::RealTime(RealTime::Reset);
    let reset = tutti_nodes_contract::midi::timed(0, Message::System(Group::MIN, message).into());
    is(cents(&mut rig, &[reset, on(1, 60)]), 0.0);
}

/// A voice no note was struck for, one a controller started, takes its keycenter's tuning.
#[test]
fn a_controllers_voice_takes_its_keys_tuning() {
    let mut rig = keyed("on_locc20=127 on_hicc20=127");
    is(
        cents(&mut rig, &then(retune(60, 62), control(0, 20, 127))),
        200.0,
    );
}

/// A note's own pitch stands for its key and its tuning (M2-104 section 7.4.15.2), and goes
/// through `pitch_keytrack` as the key does.
#[test]
fn a_told_pitch_stands_for_the_tuned_key() {
    for (keytrack, wanted) in [(100, 300.0), (50, 150.0)] {
        let mut rig = keyed(&format!("pitch_keytrack={keytrack}"));
        let events = then(then(retune(60, 62), told(60, 63)), on(0, 60));
        is(cents(&mut rig, &events), wanted);
        // A tuning that comes later does not take it back.
        is(cents(&mut rig, &retune(60, 65)), wanted);
    }
}

/// A Per-Note Pitch Bend bends its own note, whatever the region's keytracking.
#[test]
fn a_per_note_bend_is_not_keytracked() {
    for keytrack in [100, 0] {
        let mut rig = keyed(&format!("pitch_keytrack={keytrack}"));
        is(cents(&mut rig, &[on(0, 60), bent_an_octave(61)]), 0.0);
        is(cents(&mut rig, &[bent_an_octave(60)]), 1_200.0);
    }
}

/// A note the pedal keeps sounding still takes its per-note messages.
#[test]
fn a_note_whose_key_is_up_still_bends() {
    let mut rig = keyed("");
    is(
        cents(&mut rig, &[control(0, 64, 127), on(0, 60), off(1, 60)]),
        0.0,
    );
    is(cents(&mut rig, &[]), 0.0);
    is(cents(&mut rig, &[bent_an_octave(60)]), 1_200.0);
}

/// Channel Fine and Coarse Tuning and Master Coarse Tuning add, without `pitch_keytrack`, and
/// the wheel is read once, by the file's range.
#[test]
fn channel_and_master_tuning_add_to_the_wheel() {
    let mut rig = keyed("pitch_keytrack=0 bend_up=1200");
    // Coarse two semitones up, fine 50 cents: MSB 0x60 is half way to the top.
    let tuned = [&rpn(2, 66)[..], &rpn(1, 0x60), &[on(0, 60)]].concat();
    is(cents(&mut rig, &tuned), 250.0);
    is(cents(&mut rig, &master(1)), 350.0);
    let top = midi1(0, channel_voice::Message::PitchBend(U14::MAX));
    is(cents(&mut rig, &[top]), 350.0 + 1_200.0);
}

/// The release region a pedal delays sounds at its note's own pitch, after blocks in which the
/// note had no voice and its key was up.
#[test]
fn a_delayed_release_sounds_at_its_notes_pitch() {
    let mut rig = keyed("trigger=release rt_dead=on");
    let struck = [control(0, 64, 127), told(60, 63), on(0, 60), off(1, 60)];
    rig.play(1_000, &struck);
    is(cents(&mut rig, &[control(0, 64, 0)]), 300.0);
}

/// Three hundred notes of another key, more than the node keeps of notes that are over.
fn many_more() -> Vec<Timed<Ump>> {
    (0..300)
        .flat_map(|at| [on(2 * at, 72), off(2 * at + 1, 72)])
        .collect()
}

#[test]
fn a_note_long_over_is_ended_for_a_new_one() {
    let mut rig = keyed("trigger=release rt_dead=on lokey=60 hikey=60");
    let struck = [control(0, 64, 127), told(60, 63), on(0, 60), off(1, 60)];
    rig.play(1_000, &struck);
    rig.play(1_000, &many_more());
    is(cents(&mut rig, &[control(0, 64, 0)]), 0.0);
}

/// A note that a voice sounds is kept, however many are struck after it.
#[test]
fn a_sounding_note_is_kept_past_many_more() {
    let mut rig = keyed("lokey=60 hikey=60");
    let struck = [control(0, 64, 127), on(0, 60), off(1, 60)];
    rig.play(1_000, &struck);
    rig.play(1_000, &many_more());
    let out = rig.play(2_000, &[bent_an_octave(60)]);
    let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
    is(1_200.0 * rate.log2(), 1_200.0);
}

/// A controller's region sounds its key, not a note struck there before.
#[test]
fn a_controllers_voice_takes_no_past_notes_pitch() {
    let mut rig = keyed("on_locc20=127 on_hicc20=127");
    let struck = [retune(60, 62), vec![told(60, 63), on(0, 60), off(1, 60)]].concat();
    rig.play(1_000, &struck);
    is(cents(&mut rig, &[control(0, 20, 127)]), 200.0);
}

/// A key struck again under the pedal: each delayed release sounds at its own note's pitch,
/// so the two together climb the ramp by the sum of their rates.
#[test]
fn each_delayed_release_of_a_key_has_its_own_notes_pitch() {
    let mut rig = keyed("trigger=release rt_dead=on");
    // Each Note On states its own pitch (the Pitch 7.9 attribute), which is that note's alone.
    let twice = [
        control(0, 64, 127),
        pitched(0, 60, 63),
        off(1, 60),
        pitched(2, 60, 65),
        off(3, 60),
    ];
    rig.play(1_000, &twice);
    let out = rig.play(2_000, &[control(0, 64, 0)]);
    let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
    let wanted = 2.0_f64.powf(300.0 / 1_200.0) + 2.0_f64.powf(500.0 / 1_200.0);
    assert!((rate - wanted).abs() < 1e-4, "{rate} for {wanted}");
}

/// With the pitch set by Registered Per-Note Controller #3, the value of a key moves every note
/// of it still sounding, released ones too, until a Detach (M2-104 7.4.5): sent between two
/// strikes, it leaves the first delayed release at its own pitch.
#[test]
fn a_detach_between_two_strikes_keeps_the_first_delayed_releases_pitch() {
    let detach = voice(
        0,
        ChannelVoice::PerNoteManagement {
            note: note(60),
            management: PerNoteManagement::Detach,
        },
    );
    let semitones = |cents: f64| 2.0_f64.powf(cents / 1_200.0);
    for (between, first) in [(Some(detach), 300.0), (None, 500.0)] {
        let mut rig = keyed("trigger=release rt_dead=on");
        let mut events = vec![control(0, 64, 127), told(60, 63), on(0, 60), off(0, 60)];
        events.extend(between);
        events.extend([told(60, 65), on(0, 60), off(0, 60)]);
        rig.play(1_000, &events);
        let out = rig.play(2_000, &[control(0, 64, 0)]);
        let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0);
        let wanted = semitones(first) + semitones(500.0);
        assert!((rate - wanted).abs() < 1e-4, "{rate} for {wanted}");
    }
}

/// Each file's selector numbers its notes anew, so a note keeps no record of a file that is
/// gone: a controller's voice of a later file takes no earlier note's pitch.
#[test]
fn a_new_files_records_are_not_an_old_notes() {
    let text = "<region> sample=ramp.wav lokey=0 hikey=127 pitch_keycenter=60 amp_veltrack=0 \
                on_locc20=127 on_hicc20=127";
    for loads in 1..=4 {
        let mut rig = Rig::new(text, config(8));
        // A region the key starts, for the note to have the first record.
        let struck = [told(60, 63), on(0, 60), off(1, 60)];
        rig.play(1_000, &struck);
        for _ in 0..loads {
            let _waiting = rig.handle.set(loaded(text));
            rig.play(100, &[]);
            drop(rig.handle.collect());
        }
        is(cents(&mut rig, &[control(0, 20, 127)]), 0.0);
    }
}

/// [`keyed`], built with a tuning under which key 60 sounds as note 62.
fn built_with_a_tuning() -> Rig {
    let text = "<region> sample=ramp.wav lokey=0 hikey=127 pitch_keycenter=60 amp_veltrack=0";
    let table = KeyTable::from_pitches(|key| (key.get() == 60).then(|| Semitones::new(62.0)));
    let config = SfzConfig {
        tuning: table.ok(),
        ..config(8)
    };
    let (mut node, handle) = SfzNode::new(loaded::<f64>(text), config);
    // A first processor, gone before the one that plays.
    drop(prepare_alone::<f64>(&mut node, &RenderConfig::default()).expect("the node prepares"));
    Rig::from_node(node, handle)
}

#[test]
fn a_node_built_with_a_tuning_reads_its_file_at_it() {
    is(cents(&mut built_with_a_tuning(), &[on(0, 60)]), 200.0);
    // A real-time change is over it.
    let mut events = retune(60, 64);
    events.push(on(0, 60));
    is(cents(&mut built_with_a_tuning(), &events), 400.0);
}

#[test]
fn a_system_reset_brings_back_the_tuning_built_in() {
    let mut events = retune(60, 64);
    events.push(tutti_nodes_contract::midi::timed(
        0,
        Message::System(Group::MIN, system::Message::RealTime(RealTime::Reset)).into(),
    ));
    events.push(on(0, 60));
    is(cents(&mut built_with_a_tuning(), &events), 200.0);
}

#[test]
fn a_general_midi_system_on_leaves_the_tuning() {
    let system_on = || sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]);
    let mut events = system_on();
    events.push(on(0, 60));
    is(cents(&mut built_with_a_tuning(), &events), 200.0);
    let mut events = system_on();
    events.extend(rpn(3, 0));
    events.push(on(0, 60));
    is(cents(&mut built_with_a_tuning(), &events), 200.0);
}

/// General MIDI System On, of either level, and System Off ask a device to enter or leave
/// General MIDI, which the node has none of: the sounding note goes on at its controller's
/// level, its tuning and the Master Volume.
#[test]
fn a_general_midi_system_message_changes_nothing() {
    assert!(matches!(SfzConfig::MODES, Modes::Own(..)));
    // General MIDI 2's square law: the square of the value's share of the largest.
    let volume = (f64::from(0x2000) / 16_383.0).powi(2);
    for system in [0x01, 0x03, 0x02] {
        let mut rig = keyed("amplitude_oncc1=100");
        let mut events = vec![control(0, 1, 64)];
        events.extend(retune(60, 62));
        events.extend(master(1));
        events.extend(sysex(0, &[0xF0, 0x7F, 0x7F, 0x04, 0x01, 0x00, 0x40, 0xF7]));
        events.push(on(0, 60));
        rig.play(1_000, &events);
        let out = rig.play(2_000, &sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, system, 0xF7]));
        let amplitude = 64.0 / 127.0 * volume;
        let rate = (out[1_999] - out[999]) / level(1_000.0 / 100_000.0) / amplitude;
        is(1_200.0 * rate.log2(), 300.0);
    }
}

/// A bounce is a fork: it plays at the tuning its node was built with.
#[test]
fn a_fork_keeps_the_tuning() {
    let (node, handle) = built_with_a_tuning().handle.fork();
    is(
        cents(&mut Rig::from_node(node, handle), &[on(0, 60)]),
        200.0,
    );
}

/// An instrument set later plays at the tuning too.
#[test]
fn a_new_instrument_keeps_the_tuning() {
    let text = "<region> sample=ramp.wav lokey=0 hikey=127 pitch_keycenter=60 amp_veltrack=0";
    let mut rig = built_with_a_tuning();
    rig.play(100, &[]);
    let _waiting = rig.handle.set(loaded(text));
    rig.play(100, &[]);
    drop(rig.handle.collect());
    is(cents(&mut rig, &[on(0, 60)]), 200.0);
}

/// The node keeps what is a note's own (its pitch here, M2-104 section 7.4.3's Attribute
/// Pitch 7.9) for four strikes of a key. A fifth puts out the oldest, whose voice sounds on at
/// its key's tuning.
#[test]
fn a_fifth_strike_of_a_key_puts_out_what_was_the_oldest_notes_own() {
    let mut rig = keyed("");
    let strike = |attribute| {
        let message = ChannelVoice::NoteOn {
            note: note(60),
            velocity: Velocity::MAX,
            attribute,
        };
        voice(0, message)
    };
    // The sum of the voices' speeds through the ramp, over 2000 frames that start with `events`.
    let speeds = |rig: &mut Rig, events: &[Timed<Ump>]| {
        let out = rig.play(2_000, events);
        (out[1_999] - out[999]) / level(1_000.0 / 100_000.0)
    };

    // An octave up, at twice the speed, and three at the key's own.
    let up = Attribute::Pitch7_9(Pitch::from(note(72)));
    let plain = || strike(Attribute::NoAttributeData);
    let four = speeds(&mut rig, &[strike(up), plain(), plain(), plain()]);
    assert!((four - 5.0).abs() < 1e-3, "{four}");

    let five = speeds(&mut rig, &[plain()]);
    assert!(
        (five - 5.0).abs() < 1e-3,
        "{five}: the oldest kept its pitch"
    );
}

/// Channel Coarse and Fine Tuning move a note that sounds, and are no value of its own that it
/// is told of.
#[test]
fn a_channel_tuning_moves_a_note_that_sounds() {
    let mut rig = keyed("");
    is(cents(&mut rig, &[on(0, 60)]), 0.0);
    is(cents(&mut rig, &rpn(2, 66)), 200.0);
    is(cents(&mut rig, &rpn(1, 0x60)), 250.0);
}
