//! Controller Destination Setting (General MIDI 2 section 4.6; CA-022) on `SynthVoice`: Channel
//! Pressure (section 4.6.1) and a Control Change (section 4.6.2) routed to the pitch, the filter
//! cutoff, the amplitude and the LFO's three depths.

use crate::support::{assert_stream, control, on, rules, streams, sysex};
use crate::vibrato::{CYCLE, assert_swing};
use tutti_events::Timed;
use tutti_graph_contract::Instance;
use tutti_nodes_contract::midi::{first_address, midi1_ump, timed};
use tutti_nodes_instrument::{GAIN_RAMP, Instrument, MelodicPatch, SynthVoice};
use tutti_ump::Ump;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice;
use tutti_units::{Hz, Normalized, Seconds};

const RATE: f64 = 48_000.0;
const CUTOFF: f64 = 1_000.0;

const PITCH: u8 = 0;
const CUTOFF_CONTROL: u8 = 1;
const AMPLITUDE: u8 = 2;
const LFO_PITCH: u8 = 3;
pub(crate) const LFO_FILTER: u8 = 4;
const LFO_AMPLITUDE: u8 = 5;

/// Channel Pressure routed to `pairs` on the first Channel, at frame 0.
pub(crate) fn pressure_to(pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    destinations(&[0x01, 0x00], pairs)
}

/// Control Change `controller` routed to `pairs` on the first Channel, at frame 0.
fn control_to(controller: u8, pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    destinations(&[0x03, 0x00, controller], pairs)
}

fn destinations(source: &[u8], pairs: &[(u8, u8)]) -> Vec<Timed<Ump>> {
    let mut bytes = vec![0xF0, 0x7F, 0x7F, 0x09];
    bytes.extend_from_slice(source);
    bytes.extend(pairs.iter().flat_map(|&(pp, rr)| [pp, rr]));
    bytes.push(0xF7);
    sysex(0, &bytes)
}

pub(crate) fn pressure(frame: u64, value: u8) -> Timed<Ump> {
    let message = channel_voice::Message::ChannelPressure(U7::new(value).unwrap());
    timed(frame, midi1_ump(first_address(), message))
}

/// The part of the whole a 7-bit `value` is once scaled to 32 bits (M2-115): 64 is the centre.
fn part(value: u8) -> f64 {
    match value {
        0 => 0.0,
        64 => 0.5,
        127 => 1.0,
        _ => panic!("no figure for {value}"),
    }
}

/// The left stream of a `SynthVoice` instrument with the filter at `cutoff` and a flat
/// envelope, given `events`.
fn played_at(cutoff: f64, events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    let (voice, controls) = SynthVoice::new();
    controls.cutoff.store(Hz::new(cutoff));
    controls.attack.store(Seconds::new(0.0));
    controls.sustain.store(Normalized::MAX);
    let (node, _) = Instrument::new(rules(4), MelodicPatch, voice);
    let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), blocks);
    left
}

/// A4 after `events`, at [`CUTOFF`].
fn a4(mut events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    events.push(on(0, 69));
    played_at(CUTOFF, events, blocks)
}

fn peak(stream: &[f64]) -> f64 {
    stream.iter().fold(0.0, |most, y| most.max(y.abs()))
}

/// Section 4.6, Pitch Control: a range byte of 4CH is 12 semitones at the source's full value,
/// from either source, and the two are added.
#[test]
fn pitch_control_moves_the_pitch_by_its_range() {
    // An open filter, so the wave's crossings are the oscillator's.
    let play = |mut events: Vec<Timed<Ump>>| {
        events.push(on(0, 69));
        played_at(20_000.0, events, 200)
    };
    let mut events = pressure_to(&[(PITCH, 0x4C)]);
    events.push(pressure(0, 127));
    assert_swing_about(&play(events), 1200.0);
    let mut events = control_to(16, &[(PITCH, 0x34)]);
    events.push(control(0, 16, 127));
    assert_swing_about(&play(events), -1200.0);
    let mut events = control_to(16, &[(PITCH, 0x4C)]);
    events.extend(pressure_to(&[(PITCH, 0x47)]));
    events.extend([control(0, 16, 64), pressure(0, 127)]);
    assert_swing_about(&play(events), 1200.0 * part(64) + 700.0);
}

/// Every cycle of `stream` at `cents` from A4.
fn assert_swing_about(stream: &[f64], cents: f64) {
    for (frame, got) in crate::vibrato::pitches(&stream[480..]) {
        assert!(
            (got - cents).abs() < 3.0,
            "frame {frame}: {got}, want {cents}"
        );
    }
}

/// Section 4.6, Filter Cutoff Control: `(rr - 40H) * 150` cents at the source's full value,
/// linear in cents below it, and added across the two sources. The note is the note of a cutoff
/// cell moved by that.
#[test]
fn filter_cutoff_control_moves_the_cutoff_by_its_range() {
    for (rr, value) in [(0x50, 127), (0x30, 127), (0x50, 64), (0x60, 0)] {
        let cents = (f64::from(rr) - 64.0) * 150.0 * part(value);
        let mut events = pressure_to(&[(CUTOFF_CONTROL, rr)]);
        events.push(pressure(0, value));
        let got = a4(events, 40);
        let want = played_at(CUTOFF * (cents / 1200.0).exp2(), vec![on(0, 69)], 40);
        assert_stream(&got, |n| want[n], 1e-6, &format!("rr {rr}, value {value}"));
    }
    let mut events = pressure_to(&[(CUTOFF_CONTROL, 0x48)]);
    events.extend(control_to(16, &[(CUTOFF_CONTROL, 0x48)]));
    events.extend([control(0, 16, 127), pressure(0, 127)]);
    let got = a4(events, 40);
    let want = played_at(CUTOFF * 4.0, vec![on(0, 69)], 40);
    assert_stream(&got, |n| want[n], 1e-6, "both sources");
}

/// Section 4.6, Amplitude Control: `rr / 64` of the note's amplitude at the source's full
/// value, 40H none, and a straight line from the whole below it.
#[test]
fn amplitude_control_scales_the_note_by_its_range() {
    let plain = a4(Vec::new(), 40);
    for (rr, value) in [(127, 127), (0, 127), (0, 64), (64, 127), (32, 0)] {
        let gain = 1.0 + (f64::from(rr) / 64.0 - 1.0) * part(value);
        let mut events = pressure_to(&[(AMPLITUDE, rr)]);
        events.push(pressure(0, value));
        let got = a4(events, 40);
        assert_stream(
            &got,
            |n| plain[n] * gain,
            1e-6,
            &format!("rr {rr}, value {value}"),
        );
    }
}

/// Section 4.6, LFO Amplitude Depth: `rr / 127` of the amplitude, taken away at the bottom of
/// the LFO's wave and none of it at the top.
#[test]
fn lfo_amplitude_depth_shakes_the_level() {
    let plain = a4(Vec::new(), 200);
    for (rr, value) in [(127, 127), (127, 64), (32, 127)] {
        let depth = f64::from(rr) / 127.0 * part(value);
        let mut events = control_to(16, &[(LFO_AMPLITUDE, rr)]);
        events.push(control(0, 16, value));
        let got = a4(events, 200);
        let want = |n: usize| {
            let wave = (std::f64::consts::TAU * n as f64 / CYCLE as f64).sin();
            plain[n] * (1.0 - depth * (1.0 - wave) / 2.0)
        };
        assert_stream(&got, want, 1e-6, &format!("rr {rr}, value {value}"));
    }
}

/// Section 4.6, LFO Pitch Depth: `rr * 600 / 127` cents either side at the source's full value,
/// added to the Modulation Wheel's.
#[test]
fn lfo_pitch_depth_adds_to_the_vibrato() {
    let play = |mut events: Vec<Timed<Ump>>| {
        events.push(on(0, 69));
        played_at(20_000.0, events, 600)
    };
    for (rr, value) in [(127, 127), (127, 64), (32, 127)] {
        let cents = f64::from(rr) * 600.0 / 127.0 * part(value);
        let mut events = pressure_to(&[(LFO_PITCH, rr)]);
        events.push(pressure(0, value));
        assert_swing(&play(events), 0, cents, &format!("rr {rr}, value {value}"));
    }
    let mut events = pressure_to(&[(LFO_PITCH, 32)]);
    events.extend([pressure(0, 127), control(0, 1, 127)]);
    let both = 50.0 + 32.0 * 600.0 / 127.0;
    assert_swing(&play(events), 0, both, "with the wheel");
}

/// Section 4.6, LFO Filter Depth: `rr * 2400 / 127` cents either side. Where the wave is at its
/// top and at its bottom, the note is the note of a cutoff moved that far up and down.
#[test]
fn lfo_filter_depth_sweeps_the_cutoff() {
    let mut events = pressure_to(&[(LFO_FILTER, 127)]);
    events.push(pressure(0, 127));
    let got = a4(events, 200);
    for (at, octaves) in [(CYCLE / 4, 2.0), (CYCLE * 3 / 4, -2.0)] {
        let span = at - 100..at + 100;
        let want = played_at(CUTOFF * f64::exp2(octaves), vec![on(0, 69)], 200);
        let apart = span
            .clone()
            .fold(0.0_f64, |most, n| most.max((got[n] - want[n]).abs()));
        let bound = 0.02 * peak(&want[span.clone()]);
        assert!(apart < bound, "at {at}: {apart} over {bound}");
        let unmoved = played_at(CUTOFF, vec![on(0, 69)], 200);
        let moved = span.fold(0.0_f64, |most, n| most.max((got[n] - unmoved[n]).abs()));
        assert!(moved > 5.0 * bound, "at {at}: the cutoff moves, {moved}");
    }
}

/// Section 4.6.2: a Control Change that is routed does what the message says alone, so a
/// routed Modulation Wheel moves no vibrato, and has it back when another controller takes the
/// routing.
#[test]
fn a_routed_modulation_wheel_moves_no_vibrato() {
    let play = |mut events: Vec<Timed<Ump>>| {
        events.extend([control(0, 1, 127), on(0, 69)]);
        played_at(20_000.0, events, 600)
    };
    let events = control_to(1, &[(AMPLITUDE, 64)]);
    assert_swing(&play(events), 0, 0.0, "routed");
    let mut events = control_to(1, &[(AMPLITUDE, 64)]);
    events.extend(control_to(16, &[(AMPLITUDE, 64)]));
    assert_swing(&play(events), 0, 50.0, "given back");
}

/// A destination that changes under a note is reached over [`GAIN_RAMP`] from its frame.
#[test]
fn a_destination_moves_a_sounding_note_over_the_ramp() {
    let ramp = (GAIN_RAMP.get() * RATE) as usize;
    let plain = a4(Vec::new(), 20);
    let mut events = pressure_to(&[(AMPLITUDE, 0)]);
    events.push(pressure(400, 127));
    let got = a4(events, 20);
    let want = |n: usize| {
        let along = (n + 1).saturating_sub(400).min(ramp) as f64 / ramp as f64;
        plain[n] * (1.0 - along)
    };
    assert_stream(&got, want, 1e-6, "ramp");
}

/// General MIDI 2 section 4.6.2: a routed Control Change does only what the message says, so a
/// volume moved, with its LSB (CC 39), before it was routed acts at its start value again.
#[test]
fn a_volume_routed_elsewhere_acts_at_its_start_value() {
    let blocks = 32;
    let plain = a4(Vec::new(), blocks);
    let moved = vec![control(0, 7, 40), control(0, 39, 127)];
    assert!(peak(&a4(moved.clone(), blocks)) < 0.5 * peak(&plain));
    let mut events = moved;
    // An Amplitude Control of 40H changes nothing.
    events.extend(control_to(7, &[(AMPLITUDE, 0x40)]));
    assert_stream(&a4(events, blocks), |n| plain[n], 0.0, "CC 7 routed");
}
