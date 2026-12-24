//! The vibrato of `SynthVoice`: Modulation Depth (CC 1, General MIDI 2 section 3.3.2) over the
//! Modulation Depth Range (RPN 5, section 3.4.4).

use crate::support::{control, off, on, rules, streams};
use tutti_events::Timed;
use tutti_midi_nodes_synth::{GAIN_RAMP, Instrument, LFO_RATE, MelodicPatch, SynthVoice};
use tutti_nodes_contract::Instance;
use tutti_ump::Ump;
use tutti_units::{Hz, Normalized, Seconds};

const RATE: f64 = 48_000.0;

/// The frames of a cycle of the LFO.
pub(crate) const CYCLE: usize = 9_600;

/// The left stream of a `SynthVoice` instrument given `events`: an open filter and a flat
/// envelope, so the wave's rising crossings of zero are its oscillator's.
fn saw(events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    let (voice, controls) = SynthVoice::new();
    controls.cutoff.store(Hz::new(20_000.0));
    controls.attack.store(Seconds::new(0.0));
    controls.sustain.store(Normalized::MAX);
    controls.release.store(Seconds::new(0.01));
    let (node, _) = Instrument::new(rules(4), MelodicPatch, voice);
    let [left, _] = streams::<f64>(Instance::new(node).with_events(0, events), blocks);
    left
}

/// The frame each cycle of `stream` is at the middle of, and how far its pitch is from A4 in
/// cents.
pub(crate) fn pitches(stream: &[f64]) -> Vec<(f64, f64)> {
    let crossings: Vec<f64> = stream
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
        .map(|(n, pair)| n as f64 + pair[0] / (pair[0] - pair[1]))
        .collect();
    crossings
        .windows(2)
        .map(|pair| {
            let hz = RATE / (pair[1] - pair[0]);
            ((pair[0] + pair[1]) / 2.0, 1200.0 * (hz / 440.0).log2())
        })
        .collect()
}

/// The lowest and highest pitch of `stream` from frame `from`, in cents from A4.
fn swing(stream: &[f64], from: usize) -> (f64, f64) {
    pitches(&stream[from..])
        .iter()
        .fold((0.0_f64, 0.0_f64), |(low, high), &(_, cents)| {
            (low.min(cents), high.max(cents))
        })
}

pub(crate) fn assert_swing(stream: &[f64], from: usize, peak: f64, what: &str) {
    let (low, high) = swing(stream, from);
    let bound = 1.0 + peak / 100.0;
    assert!(
        (high - peak).abs() < bound && (low + peak).abs() < bound,
        "{what}: swings {low} to {high} cents, want {peak} either side"
    );
}

/// RPN 5 set to `msb` semitones and `lsb` 128ths of one, at frame 0.
fn range(msb: u8, lsb: u8) -> Vec<Timed<Ump>> {
    vec![
        control(0, 101, 0),
        control(0, 100, 5),
        control(0, 6, msb),
        control(0, 38, lsb),
    ]
}

fn played(mut events: Vec<Timed<Ump>>, wheel: u8) -> Vec<f64> {
    events.extend([control(0, 1, wheel), on(0, 69)]);
    saw(events, 600)
}

/// GM2 sections 3.3.2 and 3.4.4: the full wheel reaches the Modulation Depth Range either side,
/// 50 cents at first, and the depth is linear in cents. With the wheel down there is none.
#[test]
fn the_modulation_wheel_swings_the_pitch_by_its_share_of_the_range() {
    assert_swing(&played(Vec::new(), 0), 0, 0.0, "wheel down");
    assert_swing(&played(Vec::new(), 127), 0, 50.0, "full wheel");
    assert_swing(
        &played(Vec::new(), 64),
        0,
        50.0 * 64.0 / 127.0,
        "half wheel",
    );
}

/// GM2 section 3.4.4: the range's MSB is semitones and its LSB 100/128 cents, up to the six
/// semitones a device is to reach.
#[test]
fn the_modulation_depth_range_sets_what_the_full_wheel_reaches() {
    for (msb, lsb, cents) in [(1, 0, 100.0), (0, 8, 6.25), (6, 0, 600.0)] {
        let stream = played(range(msb, lsb), 127);
        assert_swing(&stream, 0, cents, &format!("range {msb}/{lsb}"));
    }
}

/// The LFO is a sine of [`LFO_RATE`] that starts at zero, rising, with its note.
#[test]
fn the_vibrato_is_a_sine_that_starts_with_the_note() {
    assert_eq!(LFO_RATE, Hz::new(5.0));
    // A note on a voice that has played before and part way through a cycle of the node's
    // frames, so an LFO that ran on from either would be elsewhere in its wave.
    let start = 3_000;
    let mut events = range(1, 0);
    events.extend([control(0, 1, 127), on(0, 69), off(1_000, 69)]);
    events.push(on(start as u64, 69));
    let stream = saw(events, 600);
    let pitches = pitches(&stream[start..]);
    // A twelfth of a cycle in, where a sine is at half its peak and a triangle at a third; a
    // quarter in, at the top; three quarters in, at the bottom.
    for (at, want) in [
        (CYCLE / 12, 50.0),
        (CYCLE / 4, 100.0),
        (CYCLE * 3 / 4, -100.0),
        (CYCLE + CYCLE / 4, 100.0),
    ] {
        let &(frame, cents) = pitches
            .iter()
            .min_by(|a, b| (a.0 - at as f64).abs().total_cmp(&(b.0 - at as f64).abs()))
            .expect("cycles");
        assert!(
            (cents - want).abs() < 6.0,
            "frame {frame}: {cents}, want {want}"
        );
    }
}

/// A wheel moved under a note reaches it over [`GAIN_RAMP`] from its frame.
#[test]
fn the_wheel_moves_a_sounding_note_over_the_ramp() {
    // A quarter of a cycle in, at the LFO's top.
    let moved = CYCLE / 4;
    let ramp = (GAIN_RAMP.get() * RATE) as usize;
    let mut events = range(6, 0);
    events.extend([on(0, 69), control(moved as u64, 1, 127)]);
    let stream = saw(events, 300);
    let pitches = pitches(&stream);
    let near = |from: usize, to: usize| {
        pitches
            .iter()
            .filter(|(frame, _)| (from..to).contains(&(*frame as usize)))
            .map(|&(_, cents)| cents)
            .fold(0.0_f64, f64::max)
    };
    assert!(near(0, moved - 120).abs() < 1.0, "before the wheel");
    let half_way = near(moved, moved + ramp / 2);
    assert!((1.0..450.0).contains(&half_way), "on its way: {half_way}");
    let there = near(moved + ramp, moved + 2 * ramp);
    assert!(there > 570.0, "there: {there}");
}
