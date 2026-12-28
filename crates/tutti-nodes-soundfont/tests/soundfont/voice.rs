//! What a bank built in code sounds through the instrument.

use tutti_nodes_contract::midi::{note_number, timed};
use tutti_soundfont_file_testing::{Generator, amount, modulator};
use tutti_ump::midi2::{Attribute, ChannelVoice, Pitch, Velocity};
use tutti_voice_allocation::VoiceConfig;

use crate::support::{
    ATTACK_VOL, BLOCK, CHORUS, DECAY_VOL, EXCLUSIVE_CLASS, HALF, PAN, QUARTER, RELEASE_VOL, REVERB,
    SINE, SUSTAIN_VOL, config, control, control_on, file, keyed, load, node, off, on, on_to, one,
    preset, rules, sent, streams, zone,
};
use tutti_nodes_contract::midi::pitch_bend;
use tutti_nodes_soundfont::soundfont_instrument;
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::{Group, Message};

const LEFT: Generator = Generator {
    operator: PAN,
    amount: (-500_i16).to_le_bytes(),
};
const RIGHT: Generator = Generator {
    operator: PAN,
    amount: 500_i16.to_le_bytes(),
};

/// The blocks a test of a steady level reads.
const BLOCKS: usize = 30;

/// A frame by which every gain has arrived.
const STEADY: usize = 1_200;

/// The level of `stream` at [`STEADY`].
fn level(stream: &[f64]) -> f64 {
    stream[STEADY]
}

fn assert_near(got: f64, want: f64, what: &str) {
    assert!((got - want).abs() < 1e-4, "{what}: got {got}, want {want}");
}

/// The rising zero crossings of `stream` per second, at 48 kHz.
fn frequency(stream: &[f64]) -> f64 {
    let crossings: Vec<usize> = (1..stream.len())
        .filter(|&at| stream[at - 1] < 0.0 && stream[at] >= 0.0)
        .collect();
    let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
    (crossings.len() - 1) as f64 * 48_000.0 / (last - first) as f64
}

#[test]
fn a_note_sounds_the_region_of_its_key() {
    let bank = one(vec![
        zone((0, 59), QUARTER, &[]),
        zone((60, 127), HALF, &[]),
    ]);
    let low = level(&streams(node(bank.clone()), [on(0, 40, 127)], BLOCKS)[0]);
    let high = level(&streams(node(bank), [on(0, 70, 127)], BLOCKS)[0]);
    assert!(low > 0.05, "{low}");
    assert_near(high / low, 2.0, "the second sample is half the first");
}

#[test]
fn a_note_sounds_the_region_of_its_velocity() {
    let soft = tutti_soundfont_file_testing::velocities(0, 63);
    let loud = tutti_soundfont_file_testing::velocities(64, 127);
    let mut zones = vec![
        zone((0, 127), HALF, &[LEFT]),
        zone((0, 127), HALF, &[RIGHT]),
    ];
    // A velocity range follows the key range.
    zones[0].generators.insert(1, soft);
    zones[1].generators.insert(1, loud);
    let bank = one(zones);
    let [left, right, ..] = streams(node(bank.clone()), [on(0, 60, 32)], BLOCKS);
    assert!(level(&left) > 0.01 && level(&right) < 1e-6);
    let [left, right, ..] = streams(node(bank), [on(0, 60, 100)], BLOCKS);
    assert!(level(&right) > 0.01 && level(&left) < 1e-6);
}

#[test]
fn a_voice_is_stereo_and_writes_the_banks_sends() {
    let generators = [amount(PAN, -250), amount(REVERB, 500), amount(CHORUS, 250)];
    let bank = one(vec![zone((0, 127), HALF, &generators)]);
    // Reverb Send Level (CC 91) is 40 at first, and the default modulator adds it.
    let events = [control(0, 91, 0), on(0, 60, 127)];
    let [
        left,
        right,
        reverb_left,
        reverb_right,
        chorus_left,
        chorus_right,
    ] = streams(node(bank), events, BLOCKS);
    let (left, right) = (level(&left), level(&right));
    assert!(right > 0.01);
    assert_near(left / right, 3.0, "a linear pan a quarter left");
    assert_near(level(&reverb_left), left * 0.5, "reverb left");
    assert_near(level(&reverb_right), right * 0.5, "reverb right");
    assert_near(level(&chorus_left), left * 0.25, "chorus left");
    assert_near(level(&chorus_right), right * 0.25, "chorus right");
}

#[test]
fn a_controller_the_banks_modulators_name_moves_the_sound_and_no_other_does() {
    let mut zones = vec![zone((0, 127), HALF, &[])];
    // CC 20 onto initialAttenuation, linear from 0 up, 200 centibels.
    zones[0].modulators.push(modulator(0x0094, 48, 200));
    let bank = one(zones);
    let played = |number: Option<u8>| {
        let change = number.map(|number| control(0, number, 127));
        let events: Vec<_> = change.into_iter().chain([on(0, 60, 127)]).collect();
        streams(node(bank.clone()), events, BLOCKS)
    };
    let plain = played(None);
    let named = played(Some(20));
    // 200 centibels is a tenth of the amplitude, and the source reaches 127/128 of it.
    let ratio = level(&named[0]) / level(&plain[0]);
    assert!((0.09..0.11).contains(&ratio), "{ratio}");
    assert_eq!(played(Some(21)), plain, "CC 21 is named by no modulator");
    let volume = level(&played(Some(7))[0]) / level(&plain[0]);
    assert!(volume > 1.5, "a default modulator reads CC 7: {volume}");
}

#[test]
fn an_nrpn_of_soundfont_moves_the_generator_it_names() {
    let bank = one(vec![zone((0, 127), HALF, &[])]);
    let plain = level(&streams(node(bank.clone()), [on(0, 60, 127)], BLOCKS)[0]);
    // Bank 120, generator 48 (initialAttenuation), data entry above the centre of 64.
    let events = [
        control(0, 99, 120),
        control(0, 98, 48),
        control(0, 38, 0),
        control(0, 6, 65),
        on(0, 60, 127),
    ];
    let moved = level(&streams(node(bank), events, BLOCKS)[0]);
    assert!(moved < plain * 0.5 && moved >= 0.0, "{moved} of {plain}");
}

/// The frequency of the sine a note sounds, after `events` and until the end.
fn pitch_of(rules: VoiceConfig, events: Vec<tutti_events::Timed<tutti_ump::Ump>>) -> f64 {
    let bank = one(vec![zone((0, 127), SINE, &[LEFT])]);
    let node = soundfont_instrument(config(rules), bank).0;
    let [left, ..] = streams(node, events, 400);
    frequency(&left[4_800..])
}

#[test]
fn the_wheel_bends_a_note_once() {
    let plain = pitch_of(rules(), vec![on(0, 60, 127)]);
    assert!((plain - 480.0).abs() < 0.5, "{plain}");
    // The whole wheel is 2 semitones; the bank's pitch wheel modulator would add 2 more.
    let bent = pitch_of(rules(), vec![sent(0, pitch_bend(u32::MAX)), on(0, 60, 127)]);
    let want = 480.0 * (2.0_f64 / 12.0).exp2();
    assert!((bent - want).abs() < 1.0, "{bent}, want {want}");
}

#[test]
fn a_legato_note_moves_to_its_new_key() {
    let rules = VoiceConfig::legato();
    let moved = pitch_of(rules, vec![on(0, 60, 127), on(640, 64, 127)]);
    let want = 480.0 * (4.0_f64 / 12.0).exp2();
    assert!((moved - want).abs() < 1.0, "{moved}, want {want}");
}

#[test]
fn a_releasing_note_moved_to_another_key_sounds_on() {
    // An attack of -3986 timecents, 100 ms, and a release of 1 second: 100 dB over it.
    let generators = [amount(ATTACK_VOL, -3986), amount(RELEASE_VOL, 0)];
    let bank = one(vec![zone((0, 127), HALF, &generators)]);
    // Portamento Control names key 60, whose voice is releasing, so it moves to key 64.
    let events = [
        on(0, 60, 127),
        off(6_400, 60),
        control(7_040, 84, 60),
        on(7_041, 64, 127),
    ];
    let [left, ..] = streams(node(bank), events, 1_000);
    let (before, after) = (left[6_000], left[60_000]);
    assert_near(after, before, "the moved note keeps its key down");
    // It rises from where its release is, about 1.3 dB down, rather than from silence.
    let lowest = left[7_041..12_000].iter().fold(f64::MAX, |a, &y| a.min(y));
    assert!(lowest > 0.99 * left[7_040], "{lowest} of {}", left[7_040]);
}

/// GM2 section 3.3.7: the damper pressed after the key is up takes a releasing note above its
/// sustain level back to it. With no damper's rule, the same messages let the note end.
#[test]
fn a_releasing_note_the_damper_catches_holds_at_its_sustain() {
    // A decay of 1 second over 100 dB to a sustain 20 dB down, and a release of half a second.
    let generators = [
        amount(DECAY_VOL, 0),
        amount(SUSTAIN_VOL, 200),
        amount(RELEASE_VOL, -1200),
    ];
    let bank = one(vec![zone((0, 127), HALF, &generators)]);
    // The key goes up at frame 640, and the damper down at 1280, the note 4 dB down.
    let events = || [on(0, 60, 127), off(640, 60), control(1_280, 64, 127)];
    let play = |redamper| {
        let node = soundfont_instrument(config(rules().with_redamper(redamper)), bank.clone()).0;
        let [left, ..] = streams(node, events(), 1_000);
        left
    };
    let caught = play(true);
    // Frame 300 is 300 frames into the decay, 0.625 dB down, and the note holds 20 dB down.
    let want = caught[300] * 10.0_f64.powf((-20.0 + 0.625) / 20.0);
    assert!(
        (caught[60_000] - want).abs() < 1e-4 * want,
        "{} of {want}",
        caught[60_000]
    );
    assert!(play(false)[60_000] == 0.0, "no damper's rule");
}

/// A note released before it gave a frame is at no level, above no sustain: the damper at the same
/// frame leaves it silent.
#[test]
fn a_note_released_before_it_sounded_is_not_caught() {
    let bank = one(vec![zone((0, 127), HALF, &[amount(SUSTAIN_VOL, 200)])]);
    let node = soundfont_instrument(config(rules().with_redamper(true)), bank).0;
    let events = [on(0, 60, 127), off(0, 60), control(0, 64, 127)];
    let [left, ..] = streams(node, events, BLOCKS);
    assert!(left[960..].iter().all(|&y| y == 0.0), "{}", left[960]);
}

#[test]
fn a_released_note_ends_and_frees_its_voice() {
    let bank = one(vec![zone((0, 127), HALF, &[])]);
    let [left, ..] = streams(node(bank), [on(0, 60, 127), off(640, 60)], BLOCKS);
    assert!(left[600] > 0.05);
    // The release is -12000 timecents, 1 ms: 48 frames.
    assert!(left[960..].iter().all(|&y| y == 0.0), "{}", left[960]);
}

/// Two keys of one bank, each on a side of its own, each of exclusive class `classes`, with a
/// release of 1 second, so that nothing but a damping ends a note soon.
fn pair(classes: [i16; 2]) -> std::sync::Arc<tutti_soundfont::Bank> {
    let zone_of = |key, pan, class| {
        let generators = [pan, amount(RELEASE_VOL, 0), amount(EXCLUSIVE_CLASS, class)];
        zone((key, key), HALF, &generators)
    };
    one(vec![
        zone_of(60, LEFT, classes[0]),
        zone_of(62, RIGHT, classes[1]),
    ])
}

#[test]
fn a_note_of_an_exclusive_class_ends_the_other_note_of_it() {
    let at = 640;
    let events = || [on(0, 60, 127), on(640, 62, 127)];
    let [left, right, ..] = streams(node(pair([1, 1])), events(), BLOCKS);
    let full = left[at - 1];
    assert!(full > 0.05 && right[STEADY] > 0.05);
    // Falls rather than steps, over 6 ms, 288 frames, at the most.
    assert!(left[at] > 0.9 * full, "{} of {full}", left[at]);
    assert!(left[at + 96] < 0.1 * full && left[at + 96] >= 0.0);
    assert!(
        left[at + 288..].iter().all(|&y| y == 0.0),
        "{}",
        left[at + 288]
    );

    let [left, ..] = streams(node(pair([1, 2])), events(), BLOCKS);
    assert_near(left[STEADY], full, "another class");
    let [left, ..] = streams(node(pair([0, 0])), events(), BLOCKS);
    assert_near(left[STEADY], full, "no class");
}

#[test]
fn an_exclusive_class_is_its_presets_own() {
    let zone_of = |pan| vec![zone((0, 127), HALF, &[pan, amount(EXCLUSIVE_CLASS, 1)])];
    let presets = vec![preset(0, 0, 0), preset(0, 1, 1)];
    let bank = load(&file(presets, vec![zone_of(LEFT), zone_of(RIGHT)]));
    let program = ChannelVoice::ProgramChange {
        program: tutti_ump::midi1::U7::new(1).unwrap(),
        bank: None,
    };
    let events = [
        crate::support::sent_on(0, 1, program),
        on(0, 60, 127),
        on_to(640, 1, 60, 127),
    ];
    let [left, right, ..] = streams(node(bank), events, BLOCKS);
    assert!(left[STEADY] > 0.05 && right[STEADY] > 0.05, "both sound");
}

#[test]
fn a_keys_messages_move_its_note_and_the_drum_sets_pan_does_not() {
    let bank = load(&file(
        vec![preset(128, 0, 0)],
        vec![vec![zone((0, 127), HALF, &[])]],
    ));
    let play = |messages: Vec<tutti_events::Timed<tutti_ump::Ump>>| {
        let channel = tutti_ump::midi1::MidiChannel::new(9).unwrap();
        let rules = rules().with_rhythm_channels([channel].into_iter().collect());
        let node = soundfont_instrument(config(rules), bank.clone()).0;
        let events: Vec<_> = messages
            .into_iter()
            .chain([control_on(0, 9, 91, 0), on_to(0, 9, 42, 127)])
            .collect();
        streams(node, events, BLOCKS)
    };
    let plain = play(Vec::new());
    // Key 42 of the Standard Set has a preset Pan right of the centre.
    assert_near(level(&plain[0]), level(&plain[1]), "the bank's own pan");
    let quieter = play(keyed(0, 9, 42, &[(7, 32)]));
    assert_near(
        level(&quieter[0]),
        level(&plain[0]) * 0.5,
        "Volume 32 of 64",
    );
    let moved = play(keyed(0, 9, 42, &[(10, 127)]));
    assert!(
        level(&moved[0]) < 1e-6 && level(&moved[1]) > 0.05,
        "Pan right"
    );
    let sends = play(keyed(0, 9, 42, &[(91, 127), (93, 127)]));
    assert_near(
        level(&sends[2]),
        level(&sends[0]),
        "the whole note to reverb",
    );
    assert_near(
        level(&sends[4]),
        level(&sends[0]),
        "the whole note to chorus",
    );
}

/// The frames a note takes are the frames of the block it starts in.
#[test]
fn a_note_starts_at_the_frame_of_its_event() {
    let bank = one(vec![zone((0, 127), HALF, &[])]);
    let at = BLOCK as u64 + 3;
    let [left, ..] = streams(node(bank), [on(at, 60, 127)], 4);
    assert!(left[..at as usize].iter().all(|&y| y == 0.0));
    assert!(left[at as usize] > 0.0, "{}", left[at as usize]);
}

/// A glide starts at the pitch of its source key, also for a note that carries a pitch of its
/// own (M2-104 section 7.4.3, Pitch 7.9), whether it starts a voice or moves one.
#[test]
fn a_glide_to_a_told_pitch_starts_at_its_source() {
    let told_note = |frame| {
        sent(
            frame,
            ChannelVoice::NoteOn {
                note: note_number(64),
                velocity: Velocity::MAX,
                attribute: Attribute::Pitch7_9(Pitch::from(note_number(76))),
            },
        )
    };
    // Key 60 sounds at 480 Hz. The longest Portamento Time, and a Portamento Control from it.
    let slow_portamento = [control(0, 5, 127), control(0, 84, 60)];
    let bank = one(vec![zone((0, 127), SINE, &[LEFT])]);
    let started = [slow_portamento[0], slow_portamento[1], told_note(0)];
    let [left, ..] = streams(node(bank.clone()), started, 100);
    let heard = frequency(&left[..4_800]);
    assert!((heard - 480.0).abs() < 10.0, "a started note at {heard}");

    let moved = [
        on(0, 60, 127),
        control(640, 5, 127),
        control(640, 84, 60),
        told_note(640),
    ];
    let [left, ..] = streams(node(bank), moved, 100);
    let heard = frequency(&left[640..5_440]);
    assert!((heard - 480.0).abs() < 10.0, "a moved note at {heard}");
}

/// The damper comes up in the channel's settings when Active Sensing stops (MIDI 1.0 p.32), and a
/// voice still releasing reads it up.
#[test]
fn a_voice_reads_the_damper_up_after_the_input_went_silent() {
    let bank = {
        // A release of 16 seconds, and CC 64, linear from 0 up, onto initialAttenuation.
        let mut zones = vec![zone((0, 127), HALF, &[amount(RELEASE_VOL, 4_800)])];
        zones[0].modulators.push(modulator(0x00C0, 48, 200));
        one(zones)
    };
    let sensing = system::Message::RealTime(RealTime::ActiveSensing);
    let sensing = timed(0, Message::System(Group::MIN, sensing).into());
    // 330 ms is 15 840 frames, so 400 blocks of 64 end well past it.
    let play = |damper| {
        let events = [sensing, control(0, 64, damper), on(0, 60, 127)];
        let [left, ..] = streams(node(bank.clone()), events, 400);
        left
    };
    let (down, up) = (play(127), play(0));
    assert!(
        down[10_000] < 0.5 * up[10_000],
        "the damper takes the note down"
    );
    assert_near(down[20_000], up[20_000], "after the timeout");
    assert!(up[20_000] > 1e-3, "the note is still releasing");
}
