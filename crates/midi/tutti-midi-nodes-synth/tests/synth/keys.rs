//! The sends of the three outputs, and what Key-Based Instrument Control sets of a key of a
//! Rhythm Channel (General MIDI 2 sections 3.3.19, 3.3.20 and 4.8).

use std::f64::consts::FRAC_PI_4;

use crate::support::{Level, One, assert_stream, every_stream, rules, sysex};
use tutti_events::Timed;
use tutti_midi_nodes_synth::{GAIN_RAMP, Instrument};
use tutti_nodes_contract::Instance;
use tutti_nodes_contract::midi::{midi1_ump, midi2_ump, note_on, timed};
use tutti_ump::midi1::channel_voice::Message;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::{Address, Group, Ump};

/// Channel 1, a Melody Channel.
pub(crate) const MELODY: u8 = 0;
/// Channel 10, the Rhythm Channel.
pub(crate) const RHYTHM: u8 = 9;

/// The level of a channel at its initial Volume and Expression, as in `host`.
fn initial() -> f64 {
    (100.0 * 128.0 / 16383.0 * (127.0 * 128.0 / 16383.0_f64)).powi(2)
}

/// The position of a 7-bit Pan from -1 to 1 (RP-036: values 0 and 1 are hard left, 64 the
/// centre, 127 hard right).
fn position(pan: u8) -> f64 {
    2.0 * f64::from(pan.saturating_sub(1)) / 126.0 - 1.0
}

/// The left and right gains of the constant-power law at `position`.
fn sides(position: f64) -> [f64; 2] {
    let angle = (position.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
    [angle.cos(), angle.sin()]
}

pub(crate) fn address(channel: u8) -> Address {
    Address {
        group: Group::MIN,
        channel: MidiChannel::new(channel).unwrap(),
    }
}

pub(crate) fn note(frame: u64, channel: u8, key: u8) -> Timed<Ump> {
    timed(frame, midi2_ump(address(channel), note_on(key, u16::MAX)))
}

fn change(frame: u64, channel: u8, number: u8, value: u8) -> Timed<Ump> {
    let message = Message::ControlChange {
        controller: ControllerNumber::new(number).unwrap(),
        value: U7::new(value).unwrap(),
    };
    timed(frame, midi1_ump(address(channel), message))
}

/// Key-Based Instrument Control of `key` of `channel` (CA-023): each pair a controller number
/// and its value.
pub(crate) fn keyed(frame: u64, channel: u8, key: u8, pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    let mut bytes = vec![0xF0, 0x7F, 0x7F, 0x0A, 0x01, channel, key];
    bytes.extend(pairs.iter().flat_map(|&(number, value)| [number, value]));
    bytes.push(0xF7);
    sysex(frame, &bytes)
}

const VOLUME: u8 = 7;
pub(crate) const PAN: u8 = 10;
const REVERB: u8 = 91;
const CHORUS: u8 = 93;

/// The streams of an instrument with Channel 10 its Rhythm Channel.
fn played(events: Vec<Timed<Ump>>, blocks: usize) -> [Vec<f64>; 6] {
    let channel = MidiChannel::new(RHYTHM).unwrap();
    let rules = rules(8).with_rhythm_channels([channel].into_iter().collect());
    let (node, _) = Instrument::new(rules, One, Level::default());
    every_stream::<f64>(Instance::new(node).with_events(0, events), blocks)
}

/// The six planes hold, steadily, a note of `key` at `gain` placed at `place`, with the sends
/// `reverb` and `chorus` of it.
fn assert_note(events: Vec<Timed<Ump>>, key: u8, gain: f64, place: f64, reverb: f64, chorus: f64) {
    let streams = played(events, 8);
    let [left, right] = sides(place).map(|side| f64::from(key) / 1000.0 * initial() * gain * side);
    let want = [
        left,
        right,
        left * reverb,
        right * reverb,
        left * chorus,
        right * chorus,
    ];
    for (plane, (stream, want)) in streams.iter().zip(want).enumerate() {
        // The MIDI 1.0 values are scaled to 32 bits (M2-115).
        assert_stream(&stream[400..], |_| want, 2e-4, &format!("plane {plane}"));
    }
}

/// GM2 sections 3.3.19 and 3.3.20: the Reverb Send Level is 40 and the Chorus Send Level 0 at
/// first, and each is linear in amplitude, 127 the whole note.
#[test]
fn each_channel_sends_to_the_reverb_and_the_chorus_at_its_levels() {
    let at = |value: u8| f64::from(value) / 127.0;
    assert_note(vec![note(0, MELODY, 60)], 60, 1.0, 0.0, at(40), 0.0);
    let events = vec![
        change(0, MELODY, REVERB, 127),
        change(0, MELODY, CHORUS, 64),
        note(0, MELODY, 60),
    ];
    assert_note(events, 60, 1.0, 0.0, 1.0, at(64));
}

/// GM2 section 4.8: the key's Volume is relative to its preset, 64 leaving it as it is.
#[test]
fn a_keys_volume_scales_it_by_its_value_over_64() {
    // Appendix B's Pan of key 42 of the Standard Set is 84.
    for volume in [32, 64, 127] {
        let mut events = keyed(0, RHYTHM, 42, &[(VOLUME, volume)]);
        events.push(note(0, RHYTHM, 42));
        let gain = f64::from(volume) / 64.0;
        assert_note(events, 42, gain, position(84), 40.0 / 127.0, 0.0);
    }
}

/// GM2 section 4.8 and Appendix B: a key is at its Drum Set's preset Pan until a message gives
/// another, and the channel's Pan moves it from there.
#[test]
fn a_keys_pan_places_it_and_the_channels_pan_moves_it() {
    let send = 40.0 / 127.0;
    assert_note(vec![note(0, RHYTHM, 60)], 60, 1.0, position(99), send, 0.0);
    let mut events = keyed(0, RHYTHM, 60, &[(PAN, 1)]);
    events.push(note(0, RHYTHM, 60));
    assert_note(events, 60, 1.0, -1.0, send, 0.0);
    let mut events = keyed(0, RHYTHM, 60, &[(PAN, 32)]);
    events.extend([change(0, RHYTHM, PAN, 80), note(0, RHYTHM, 60)]);
    assert_note(events, 60, 1.0, position(32) + position(80), send, 0.0);
    // The preset and a channel hard right are kept at the right edge.
    let events = vec![change(0, RHYTHM, PAN, 127), note(0, RHYTHM, 60)];
    assert_note(events, 60, 1.0, 1.0, send, 0.0);
}

/// GM2 section 4.8: a key's Reverb Send stands for its preset, inside the channel's level.
#[test]
fn a_keys_reverb_send_is_its_part_of_the_channels() {
    for key_send in [0, 64, 127] {
        let mut events = keyed(0, RHYTHM, 60, &[(REVERB, key_send)]);
        events.extend([change(0, RHYTHM, REVERB, 100), note(0, RHYTHM, 60)]);
        let reverb = 100.0 / 127.0 * f64::from(key_send) / 127.0;
        assert_note(events, 60, 1.0, position(99), reverb, 0.0);
    }
}

/// GM2 section 4.8: a key's Chorus Send stands for its preset, inside the channel's level.
#[test]
fn a_keys_chorus_send_is_its_part_of_the_channels() {
    for key_send in [0, 32, 127] {
        let mut events = keyed(0, RHYTHM, 60, &[(CHORUS, key_send)]);
        events.extend([change(0, RHYTHM, CHORUS, 127), note(0, RHYTHM, 60)]);
        let chorus = f64::from(key_send) / 127.0;
        assert_note(events, 60, 1.0, position(99), 40.0 / 127.0, chorus);
    }
}

/// A message reaches a sounding note over [`GAIN_RAMP`], and only the key it names.
#[test]
fn a_key_based_message_moves_the_sounding_note_of_its_key() {
    let ramp = (GAIN_RAMP.get() * 48_000.0) as usize;
    let mut events = vec![note(0, RHYTHM, 42), note(0, RHYTHM, 60)];
    events.extend(keyed(100, RHYTHM, 60, &[(VOLUME, 0)]));
    let [left, ..] = played(events, 8);
    let part = |key: u8, pan: u8| f64::from(key) / 1000.0 * initial() * sides(position(pan))[0];
    let want = |n: usize| {
        let along = (n + 1).saturating_sub(100).min(ramp) as f64 / ramp as f64;
        part(42, 84) + part(60, 99) * (1.0 - along)
    };
    assert_stream(&left, want, 1e-9, "left");
}

/// GM2 section 4.8 recommends that a Melody Channel not respond.
#[test]
fn a_melody_channel_does_not_respond_to_key_based_messages() {
    let mut events = keyed(0, MELODY, 60, &[(VOLUME, 0), (PAN, 1), (REVERB, 127)]);
    events.push(note(0, MELODY, 60));
    assert_note(events, 60, 1.0, 0.0, 40.0 / 127.0, 0.0);
}

/// A note that fades out of a stolen voice fades on the sends too.
#[test]
fn a_stolen_note_fades_on_the_sends() {
    let (node, _) = Instrument::new(rules(1), One, Level::default());
    let events = [
        change(0, MELODY, REVERB, 127),
        change(0, MELODY, CHORUS, 127),
        note(0, MELODY, 100),
        note(100, MELODY, 0),
    ];
    let streams = every_stream::<f64>(Instance::new(node).with_events(0, events), 8);
    let level = 0.1 * initial() * FRAC_PI_4.cos();
    let want = |n: usize| {
        if n < 100 {
            level
        } else {
            level * (256 - (n - 100).min(256)) as f64 / 256.0
        }
    };
    for (plane, stream) in streams.iter().enumerate() {
        assert_stream(stream, want, 2e-4, &format!("plane {plane}"));
    }
}
