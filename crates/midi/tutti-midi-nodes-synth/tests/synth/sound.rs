//! The Sound Controllers, CC 71 to 78, on `SynthVoice` (General MIDI 2 sections 3.3.11 to
//! 3.3.18; RP-021): each moves its parameter from the voice's preset by the figure the voice's
//! docs state, with `x` from -1 at the value 0 through 0 at 64 to 1 at 127. The values 0, 32 and
//! 127 are `x` of -1, -0.5 and 1.

use crate::support::{One, assert_stream, control, off, on, rules, streams, sysex};
use crate::vibrato::{CYCLE, assert_swing, pitches};
use tutti_events::Timed;
use tutti_midi_nodes_synth::{GAIN_RAMP, Instrument, MelodicPatch, SynthControls, SynthVoice};
use tutti_nodes_contract::Instance;
use tutti_nodes_contract::midi::{midi1_ump, note_number, timed};
use tutti_ump::Ump;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7, channel_voice};
use tutti_units::{Hz, Normalized, Q, Seconds};

const RATE: f64 = 48_000.0;
const CUTOFF: f64 = 1_000.0;
const RESONANCE: f64 = 0.707;
const ATTACK: f64 = 0.01;
const DECAY: f64 = 0.05;
const RELEASE: f64 = 0.01;

const HARMONIC: u8 = 71;
const RELEASE_TIME: u8 = 72;
const ATTACK_TIME: u8 = 73;
const BRIGHTNESS: u8 = 74;
const DECAY_TIME: u8 = 75;
const RATE_CONTROL: u8 = 76;
const DEPTH: u8 = 77;
const DELAY: u8 = 78;

/// Each value the tests send, and its `x`.
const VALUES: [(u8, f64); 3] = [(0, -1.0), (32, -0.5), (127, 1.0)];

/// The left stream of a `SynthVoice` instrument with cells as `set` leaves them, given `events`.
fn played(set: impl FnOnce(&SynthControls), events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    let (voice, controls) = SynthVoice::new();
    controls.cutoff.store(Hz::new(CUTOFF));
    controls.resonance.store(Q::clamped(RESONANCE));
    controls.attack.store(Seconds::new(ATTACK));
    controls.decay.store(Seconds::new(DECAY));
    controls.sustain.store(Normalized::MAX);
    controls.release.store(Seconds::new(RELEASE));
    set(&controls);
    let (node, _) = Instrument::new(rules(4), MelodicPatch, voice);
    let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), blocks);
    left
}

/// A4 after `events`, with the cells as `set` leaves them.
fn a4(set: impl FnOnce(&SynthControls), mut events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    events.push(on(0, 69));
    played(set, events, blocks)
}

/// Asserts that `number` at each value of [`VALUES`] sounds as the cell `set` moves by `x`.
fn assert_moves_the_cell(number: u8, set: impl Fn(&SynthControls, f64), what: &str) {
    for (value, x) in VALUES {
        let got = a4(|_| (), vec![control(0, number, value)], 40);
        let want = a4(|controls| set(controls, x), Vec::new(), 40);
        let what = format!("{what}, value {value}");
        assert_stream(&got, |n| want[n], 1e-9, &what);
    }
}

#[test]
fn harmonic_content_scales_the_resonance_by_sixteen_either_way() {
    assert_moves_the_cell(
        HARMONIC,
        |controls, x| {
            controls
                .resonance
                .store(Q::clamped(RESONANCE * 16_f64.powf(x)));
        },
        "resonance",
    );
}

#[test]
fn brightness_moves_the_cutoff_by_4800_cents_either_way() {
    assert_moves_the_cell(
        BRIGHTNESS,
        |controls, x| {
            controls
                .cutoff
                .store(Hz::new(CUTOFF * (4_800.0 * x / 1_200.0).exp2()));
        },
        "cutoff",
    );
}

#[test]
fn the_attack_time_control_scales_the_attack_by_sixteen_either_way() {
    assert_moves_the_cell(
        ATTACK_TIME,
        |controls, x| {
            controls.attack.store(Seconds::new(ATTACK * 16_f64.powf(x)));
        },
        "attack",
    );
}

#[test]
fn the_decay_time_control_scales_the_decay_by_sixteen_either_way() {
    // A fall to a fifth of the peak, so the decay is heard.
    let fifth = |controls: &SynthControls| {
        controls
            .sustain
            .store(Normalized::new(0.2).expect("in range"));
    };
    for (value, x) in VALUES {
        let got = a4(fifth, vec![control(0, DECAY_TIME, value)], 200);
        let want = a4(
            |controls| {
                fifth(controls);
                controls.decay.store(Seconds::new(DECAY * 16_f64.powf(x)));
            },
            Vec::new(),
            200,
        );
        assert_stream(&got, |n| want[n], 1e-9, &format!("decay, value {value}"));
    }
}

/// The release falls from the sustain at the peak in the release time, so the last frame heard
/// says how long it took. The control arrives under the note, before the release.
#[test]
fn the_release_time_control_scales_the_release_by_sixteen_either_way() {
    let released = 1_000;
    for (value, x) in VALUES {
        let events = vec![
            on(0, 69),
            control(500, RELEASE_TIME, value),
            off(released, 69),
        ];
        let stream = played(|_| (), events, 200);
        let last = stream.iter().rposition(|&y| y != 0.0).expect("a note");
        let want = released as f64 + RELEASE * 16_f64.powf(x) * RATE;
        assert!(
            (last as f64 - want).abs() <= 4.0,
            "value {value}: the last frame heard is {last}, want {want}"
        );
    }
}

/// A note of A4 with the Modulation Wheel full, the filter open and no attack.
fn wobbled(mut events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    events.push(control(0, 1, 127));
    events.push(on(0, 69));
    let open = |controls: &SynthControls| {
        controls.cutoff.store(Hz::new(20_000.0));
        controls.attack.store(Seconds::new(0.0));
    };
    played(open, events, blocks)
}

/// The pitch of the cycle of `stream` nearest frame `at`, in cents from A4.
fn pitch_at(stream: &[f64], at: f64) -> f64 {
    pitches(stream)
        .into_iter()
        .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
        .expect("cycles")
        .1
}

#[test]
fn the_vibrato_rate_control_doubles_or_halves_the_lfos_rate() {
    for (value, x) in VALUES {
        let stream = wobbled(vec![control(0, RATE_CONTROL, value)], 500);
        let cycle = CYCLE as f64 / x.exp2();
        for (part, want) in [(0.25, 50.0), (0.75, -50.0), (1.25, 50.0)] {
            let got = pitch_at(&stream, cycle * part);
            assert!(
                (got - want).abs() < 3.0,
                "value {value}, {part} of a cycle: {got}, want {want}"
            );
        }
    }
}

#[test]
fn the_vibrato_depth_control_adds_50_cents_either_way() {
    for (value, x) in VALUES {
        let stream = wobbled(vec![control(0, DEPTH, value)], 500);
        assert_swing(&stream, 0, 50.0 + 50.0 * x, &format!("value {value}"));
    }
    // With the wheel down, the control alone, and below the centre nothing to take from.
    for (value, cents) in [(127, 50.0), (0, 0.0)] {
        let stream = a4(
            |controls| {
                controls.cutoff.store(Hz::new(20_000.0));
            },
            vec![control(0, DEPTH, value)],
            500,
        );
        assert_swing(&stream, 480, cents, &format!("wheel down, value {value}"));
    }
}

/// The delay is 2 s at 127, and the preset is none, which a lower value cannot shorten. The sine
/// starts at zero when it ends.
#[test]
fn the_vibrato_delay_control_holds_the_pitch_back_up_to_two_seconds() {
    let delay = 2.0 * RATE;
    let stream = wobbled(vec![control(0, DELAY, 127)], 1_700);
    let before = &stream[..delay as usize];
    assert_swing(before, 0, 0.0, "before the delay ends");
    let quarter = CYCLE as f64 / 4.0;
    for (at, want) in [(delay + quarter, 50.0), (delay + 3.0 * quarter, -50.0)] {
        let got = pitch_at(&stream, at);
        assert!((got - want).abs() < 3.0, "frame {at}: {got}, want {want}");
    }
    let lower = wobbled(vec![control(0, DELAY, 0)], 200);
    let got = pitch_at(&lower, quarter);
    assert!((got - 50.0).abs() < 3.0, "no delay: {got}");
}

/// The delay is the one the channel had when the note began.
#[test]
fn a_vibrato_delay_sent_under_a_note_leaves_its_vibrato() {
    let stream = wobbled(vec![control(1_000, DELAY, 127)], 200);
    let got = pitch_at(&stream, CYCLE as f64 / 4.0);
    assert!((got - 50.0).abs() < 3.0, "{got}");
}

#[test]
fn a_sound_controller_moves_a_sounding_note_over_the_ramp() {
    let moved = 4_800;
    let ramp = (GAIN_RAMP.get() * RATE) as usize;
    let got = a4(|_| (), vec![control(moved as u64, BRIGHTNESS, 127)], 300);
    let dull = a4(|_| (), Vec::new(), 300);
    let bright = a4(
        |controls| controls.cutoff.store(Hz::new(CUTOFF * 16.0)),
        Vec::new(),
        300,
    );
    assert_stream(&got[..moved], |n| dull[n], 0.0, "before the control");
    // The filter's state dies away within a few periods of the cutoff it was designed for.
    let there = moved + ramp + 2_000;
    assert_stream(&got[there..], |n| bright[there + n], 1e-6, "after the ramp");
    // On the way, not there at once.
    let first = moved + 1..moved + ramp / 8;
    let apart = first
        .map(|n| (got[n] - bright[n]).abs())
        .fold(0.0, f64::max);
    assert!(apart > 0.05, "at the bright cutoff at once: {apart}");
}

/// All eight away from the centre.
fn all_moved() -> Vec<Timed<Ump>> {
    (HARMONIC..=DELAY)
        .map(|number| control(0, number, 100))
        .collect()
}

/// A note under the wheel, released, with a sustain below the peak: every one of the eight is
/// heard in it.
fn telling(mut events: Vec<Timed<Ump>>) -> Vec<f64> {
    events.extend([control(0, 1, 127), on(0, 69), off(12_000, 69)]);
    let part = |controls: &SynthControls| {
        controls
            .sustain
            .store(Normalized::new(0.5).expect("in range"));
    };
    played(part, events, 1_500)
}

#[test]
fn a_general_midi_reset_returns_every_sound_controller_to_its_default() {
    let plain = telling(Vec::new());
    for number in HARMONIC..=DELAY {
        let moved = telling(vec![control(0, number, 100)]);
        assert!(moved != plain, "CC {number} is heard");
    }
    let gm2_on = sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]);
    let gm1_on = sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]);
    for (reset, what) in [(gm2_on, "GM2 System On"), (gm1_on, "GM1 System On")] {
        // The reference has the message too, so only the controllers differ.
        let want = telling(reset.clone());
        let got = telling([all_moved(), reset].concat());
        assert_stream(&got, |n| want[n], 0.0, what);
    }
}

/// RP-015: "Do NOT reset Sound Controllers (#70-#79)".
#[test]
fn reset_all_controllers_leaves_the_sound_controllers() {
    let want = telling(all_moved());
    let got = telling([all_moved(), vec![control(0, 121, 0)]].concat());
    assert_stream(&got, |n| want[n], 0.0, "after Reset All Controllers");
}

/// A Control Change that Controller Destination Setting routes does only what the message says
/// (General MIDI 2 section 4.6.2): each Sound Controller routed to the pitch does what
/// controller 16 routed there does, even one that had moved its sound before the routing.
#[test]
fn a_routed_sound_controller_does_only_its_destination() {
    let routed = |number: u8, before: bool| {
        let mut events = Vec::new();
        if before {
            events.push(control(0, number, 100));
        }
        // 4CH: 12 semitones at the source's full value.
        events.extend(sysex(
            0,
            &[0xF0, 0x7F, 0x7F, 0x09, 0x03, 0x00, number, 0x00, 0x4C, 0xF7],
        ));
        events.push(control(0, number, 127));
        telling(events)
    };
    let want = routed(16, false);
    for number in HARMONIC..=DELAY {
        for before in [false, true] {
            let what = format!("CC {number}, moved before the routing: {before}");
            assert_stream(&routed(number, before), |n| want[n], 0.0, &what);
        }
    }
}

/// General MIDI 2 sections 3.3.11 to 3.3.18: "Rhythm Channels shall not respond to this
/// message", for each of the eight.
#[test]
fn a_rhythm_channel_does_not_respond_to_the_sound_controllers() {
    let tenth = MidiChannel::new(9).expect("a channel");
    let to_tenth = |message| timed(0, midi1_ump(tenth.into(), message));
    let play = |numbers: &[u8]| {
        // GM2 System On makes Channel 10 a Rhythm Channel.
        let mut events = sysex(0, &[0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7]);
        events.extend(numbers.iter().map(|&number| {
            to_tenth(channel_voice::Message::ControlChange {
                controller: ControllerNumber::new(number).expect("a controller"),
                value: U7::new(100).expect("7 bits"),
            })
        }));
        events.push(to_tenth(channel_voice::Message::NoteOn {
            note: note_number(69),
            velocity: U7::new(64).expect("7 bits"),
        }));
        let (node, _) = Instrument::new(rules(4), One, SynthVoice::new().0);
        let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), 40);
        left
    };
    let plain = play(&[]);
    assert!(plain.iter().any(|&y| y != 0.0), "the key sounds");
    let sent: Vec<u8> = (HARMONIC..=DELAY).collect();
    assert_stream(&play(&sent), |n| plain[n], 0.0, "a Rhythm Channel");
}
