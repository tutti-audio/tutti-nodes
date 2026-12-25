//! The pitch the device adds to a voice, read off the ramp: a note a whole tone up reads its
//! file 2^(200/1200) times as fast. Every figure is in cents, worked from the message and the
//! region's `pitch_keytrack`.

use tutti_events::Timed;
use tutti_midi1::U14;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::system::{self, RealTime};
use tutti_ump::midi2::{BendValue, ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::{Group, Message, Ump};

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
