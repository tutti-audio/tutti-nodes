//! General MIDI 2's Sound Controllers, CC 71 to 78 (sections 3.3.11 to 3.3.18), on a bank.
//!
//! Each is an offset of a generator, so the bank that states the offset in that generator sounds
//! the same note with the controller at its middle. The envelope's times are read off a constant
//! sample.

use tutti_events::Timed;
use tutti_soundfont_file_testing::{Generator, Zone, amount, modulator};
use tutti_ump::Ump;

use crate::support::{
    ATTACK_VOL, HALF, RELEASE_VOL, SINE, control, node, off, on, one, routed, streams, zone,
};

const VIB_LFO_TO_PITCH: u16 = 6;
const INITIAL_CUTOFF: u16 = 8;
const INITIAL_Q: u16 = 9;
const DELAY_VIB_LFO: u16 = 23;
const FREQ_VIB_LFO: u16 = 24;
const DECAY_VOL: u16 = 36;
const SUSTAIN_VOL: u16 = 37;

/// The source word of a Control Change read linearly from 0 up (section 8.2): the bit that
/// marks a MIDI controller, and its number.
const fn controller(number: u16) -> u16 {
    0x0080 | number
}

/// Long enough for several cycles of the vibrato's 8.176 Hz.
const BLOCKS: usize = 400;

/// The left stream of key 60 over `blocks` blocks of a bank of `zone`, after `events`.
fn left(zone: Zone, events: Vec<Timed<Ump>>, blocks: usize) -> Vec<f64> {
    let mut events: Vec<_> = events.into_iter().chain([on(0, 60, 127)]).collect();
    events.sort_by_key(|event| event.offset);
    let [left, ..] = streams(node(one(vec![zone])), events, blocks);
    left
}

fn played(of: i16, generators: &[Generator], events: Vec<Timed<Ump>>) -> Vec<f64> {
    left(zone((0, 127), of, generators), events, BLOCKS)
}

fn most_apart(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .fold(0.0_f64, |most, (a, b)| most.max((a - b).abs()))
}

/// `got` sounds as `stated` does, and not as `plain`.
#[track_caller]
fn assert_as(got: &[f64], stated: &[f64], plain: &[f64]) {
    let apart = most_apart(got, stated);
    assert!(apart < 1e-6, "apart from the stated bank by {apart}");
    let moved = most_apart(got, plain);
    assert!(moved > 0.01, "the controller moves the sound: {moved}");
}

/// Holds `number` at `value` over a bank of `of` with `base`, and at 64 over one with `stated`.
#[track_caller]
fn assert_offset(of: i16, number: u8, value: u8, base: &[Generator], stated: &[Generator]) {
    let got = played(of, base, vec![control(0, number, value)]);
    let want = played(of, stated, Vec::new());
    assert_as(&got, &want, &played(of, base, Vec::new()));
}

#[test]
fn brightness_is_an_offset_of_the_initial_cutoff() {
    let base = [amount(INITIAL_CUTOFF, 6_900)];
    assert_offset(SINE, 74, 127, &base, &[amount(INITIAL_CUTOFF, 11_700)]);
    assert_offset(SINE, 74, 0, &base, &[amount(INITIAL_CUTOFF, 2_100)]);
}

#[test]
fn harmonic_content_is_an_offset_of_the_resonance() {
    // 200 log10(16) = 240.8 centibels.
    let cutoff = amount(INITIAL_CUTOFF, 6_900);
    let stated = [cutoff, amount(INITIAL_Q, 241)];
    assert_offset(SINE, 71, 127, &[cutoff], &stated);
}

#[test]
fn the_vibrato_rate_control_is_an_offset_of_the_lfos_rate() {
    let depth = amount(VIB_LFO_TO_PITCH, 100);
    let stated = [depth, amount(FREQ_VIB_LFO, 1_200)];
    assert_offset(SINE, 76, 127, &[depth], &stated);
}

#[test]
fn the_vibrato_delay_control_below_the_middle_scales_the_lfos_delay() {
    // -6000 timecents is 31 ms, and 4250 fewer 2.7 ms.
    let depth = amount(VIB_LFO_TO_PITCH, 100);
    let base = [depth, amount(DELAY_VIB_LFO, -6_000)];
    let stated = [depth, amount(DELAY_VIB_LFO, -10_250)];
    assert_offset(SINE, 78, 0, &base, &stated);
}

/// The frames CC 78 at 96 adds, `2 x 32 / 63` seconds at 48 kHz.
const ADDED: usize = 48_762;

/// The note of a region with the default delay, 47 frames, under `events`, over the blocks that
/// reach past [`ADDED`], beside the same note with no vibrato.
fn late(generators: &[Generator], events: &[Timed<Ump>]) -> [Vec<f64>; 2] {
    let mut with = vec![amount(VIB_LFO_TO_PITCH, 100)];
    with.extend_from_slice(generators);
    let with = left(zone((0, 127), SINE, &with), events.to_vec(), 900);
    let still = left(zone((0, 127), SINE, &[]), events.to_vec(), 900);
    [with, still]
}

#[test]
fn the_vibrato_delay_control_above_the_middle_adds_a_time() {
    let [got, still] = late(&[], &[control(0, 78, 96)]);
    let before = most_apart(&got[..ADDED], &still[..ADDED]);
    assert!(before < 1e-9, "no vibrato before the added time: {before}");
    let after = most_apart(&got[ADDED..ADDED + 6_000], &still[ADDED..ADDED + 6_000]);
    assert!(after > 0.01, "and then the vibrato: {after}");
}

#[test]
fn a_bank_that_reads_the_vibrato_delay_control_gets_no_added_time() {
    // A modulator from CC 78 that moves nothing: the controller is the bank's.
    let reads = modulator(controller(78), DELAY_VIB_LFO, 0);
    let mut zone = zone((0, 127), SINE, &[amount(VIB_LFO_TO_PITCH, 100)]);
    zone.modulators.push(reads);
    let got = left(zone, vec![control(0, 78, 96)], 100);
    let [_, still] = late(&[], &[]);
    let apart = most_apart(&got, &still[..got.len()]);
    assert!(
        apart > 0.01,
        "the vibrato starts at the region's own delay: {apart}"
    );
}

#[test]
fn the_vibrato_depth_control_adds_50_cents_and_takes_down_to_none() {
    let depth = |cents| [amount(VIB_LFO_TO_PITCH, cents)];
    assert_offset(SINE, 77, 127, &depth(100), &depth(150));
    assert_offset(SINE, 77, 0, &depth(100), &depth(50));
    // A vibrato shallower than what is taken stops, whichever way it goes.
    assert_offset(SINE, 77, 0, &depth(30), &depth(0));
    assert_offset(SINE, 77, 0, &depth(-30), &depth(0));
}

/// The frames of an envelope time of -6000 timecents, 31.25 ms.
const TIME: usize = 1_500;

#[test]
fn the_attack_time_control_scales_the_attack_by_sixteen() {
    let attack = [amount(ATTACK_VOL, -6_000)];
    let got = played(HALF, &attack, vec![control(0, 73, 127)]);
    let full = got[17 * TIME - 1];
    // Half way up a linear attack of sixteen times the time.
    let half = got[8 * TIME] / full;
    assert!((half - 0.5).abs() < 0.01, "{half}");
    let plain = played(HALF, &attack, Vec::new());
    assert!((plain[TIME + 64] / full - 1.0).abs() < 0.01);
}

/// The level `after` frames into a fall of 100 dB over sixteen times [`TIME`], over `full`.
fn fallen(got: &[f64], full: f64, after: usize) -> f64 {
    20.0 * (got[after] / full).log10()
}

#[test]
fn the_release_time_control_scales_the_release_by_sixteen() {
    let release = [amount(RELEASE_VOL, -6_000)];
    // The controller comes after the note has started, so it moves a sounding note.
    let events = vec![control(100, 72, 127), off(1_000, 60)];
    let got = played(HALF, &release, events);
    let level = fallen(&got, got[900], 1_000 + 2 * TIME);
    assert!((level + 12.5).abs() < 0.3, "{level} dB, want -12.5");
}

#[test]
fn the_decay_time_control_scales_the_decay_by_sixteen() {
    let decay = [amount(DECAY_VOL, -6_000), amount(SUSTAIN_VOL, 1_000)];
    let got = played(HALF, &decay, vec![control(0, 75, 127)]);
    let level = fallen(&got, got[0], 2 * TIME);
    assert!((level + 12.5).abs() < 0.3, "{level} dB, want -12.5");
}

#[test]
fn a_controller_the_banks_modulators_read_is_left_to_them() {
    let cutoff = amount(INITIAL_CUTOFF, 9_000);
    let with = |number| {
        let mut zone = zone((0, 127), SINE, &[cutoff]);
        zone.modulators
            .push(modulator(controller(number), INITIAL_CUTOFF, -2_400));
        zone
    };
    // The bank maps Brightness, downwards: it goes down, and the offset does not take it back.
    let got = left(with(74), vec![control(0, 74, 127)], BLOCKS);
    let want = left(with(17), vec![control(0, 17, 127)], BLOCKS);
    assert_as(&got, &want, &played(SINE, &[cutoff], Vec::new()));

    // Each controller by itself: the bank does not map the resonance.
    let events = vec![control(0, 74, 64), control(0, 71, 127)];
    let got = left(with(74), events, BLOCKS);
    let mut stated = zone((0, 127), SINE, &[cutoff, amount(INITIAL_Q, 241)]);
    stated
        .modulators
        .push(modulator(controller(74), INITIAL_CUTOFF, -2_400));
    let want = left(stated, vec![control(0, 74, 64)], BLOCKS);
    let plain = left(with(74), vec![control(0, 74, 64)], BLOCKS);
    assert_as(&got, &want, &plain);
}

#[test]
fn a_routed_sound_controller_moves_no_generator() {
    // Brightness routed to the Amplitude Control, at a range of 40H: a gain of 1.
    let base = [amount(INITIAL_CUTOFF, 6_900)];
    let mut events = routed(74, &[(2, 64)]);
    events.push(control(0, 74, 127));
    let got = played(SINE, &base, events);
    let apart = most_apart(&got, &played(SINE, &base, Vec::new()));
    assert!(apart < 1e-6, "{apart}");
}
