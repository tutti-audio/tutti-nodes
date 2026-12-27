//! What General MIDI 2's Controller Destination Setting (CA-022) adds to a bank's sound.
//!
//! The source is Control Change 16, which no default modulator of a bank reads. Where a
//! destination is a generator's offset, the bank that states the offset in that generator sounds
//! the same note with nothing routed.

use tutti_events::Timed;
use tutti_soundfont_file_testing::{Generator, amount, modulator};
use tutti_ump::Ump;

use crate::support::{
    HALF, SINE, control, node, on, one, pressure, pressure_routed, routed, streams, zone,
};

const PITCH: u8 = 0;
const CUTOFF: u8 = 1;
const AMPLITUDE: u8 = 2;
const LFO_PITCH: u8 = 3;
const LFO_FILTER: u8 = 4;
const LFO_AMPLITUDE: u8 = 5;

const VIB_LFO_TO_PITCH: u16 = 6;
const INITIAL_CUTOFF: u16 = 8;
const MOD_LFO_TO_CUTOFF: u16 = 10;

const SOURCE: u8 = 16;

/// Long enough for several cycles of the LFOs' 8.176 Hz.
const BLOCKS: usize = 400;

/// The left stream of key 60 of a bank of `of` with `generators`, after `events`.
fn played(of: i16, generators: &[Generator], events: Vec<Timed<Ump>>) -> Vec<f64> {
    let bank = one(vec![zone((0, 127), of, generators)]);
    let events = events.into_iter().chain([on(0, 60, 127)]);
    let [left, ..] = streams(node(bank), events, BLOCKS);
    left
}

/// Control Change 16 routed to `destination` with `range`, at its full value.
fn full(destination: u8, range: u8) -> Vec<Timed<Ump>> {
    let mut events = routed(SOURCE, &[(destination, range)]);
    events.push(control(0, SOURCE, 127));
    events
}

/// `routed` sounds as `stated` does, and neither as `plain`.
fn assert_as(routed: &[f64], stated: &[f64], plain: &[f64]) {
    for (frame, (got, want)) in routed.iter().zip(stated).enumerate() {
        assert!(
            (got - want).abs() < 1e-6,
            "frame {frame}: got {got}, want {want}"
        );
    }
    let apart = routed
        .iter()
        .zip(plain)
        .fold(0.0_f64, |most, (a, b)| most.max((a - b).abs()));
    assert!(apart > 0.01, "the destination moves the sound: {apart}");
}

#[test]
fn pitch_control_moves_the_pitch() {
    // 4CH is 12 semitones: a sine of 480 Hz rises through zero 960 times a second.
    let left = played(SINE, &[], full(PITCH, 0x4C));
    let rises = left[4_800..]
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    let seconds = (left.len() - 4_800) as f64 / 48_000.0;
    let heard = rises as f64 / seconds;
    assert!((heard - 960.0).abs() < 3.0, "{heard}");
}

#[test]
fn filter_cutoff_control_is_an_offset_of_the_initial_cutoff() {
    // 20H is -4800 cents, from the open filter's 13500.
    let got = played(SINE, &[], full(CUTOFF, 0x20));
    let stated = played(SINE, &[amount(INITIAL_CUTOFF, 8_700)], Vec::new());
    assert_as(&got, &stated, &played(SINE, &[], Vec::new()));
}

#[test]
fn amplitude_control_scales_the_note() {
    let plain = played(HALF, &[], Vec::new());
    for range in [32, 96] {
        let got = played(HALF, &[], full(AMPLITUDE, range));
        let ratio = got[2_000] / plain[2_000];
        let want = f64::from(range) / 64.0;
        assert!((ratio - want).abs() < 1e-3, "{ratio}, want {want}");
    }
}

#[test]
fn lfo_pitch_depth_is_an_offset_of_the_vibratos() {
    // 7FH is 600 cents.
    let stated = [amount(VIB_LFO_TO_PITCH, 600)];
    let plain = played(SINE, &[], Vec::new());
    let got = played(SINE, &[], full(LFO_PITCH, 127));
    assert_as(&got, &played(SINE, &stated, Vec::new()), &plain);

    // The bank's own modulator of the Modulation Wheel adds once. The stated bank says the
    // same 50 cents for Control Change 17, so nothing else adds them for it.
    let mut events = full(LFO_PITCH, 127);
    events.push(control(0, 1, 127));
    let got = played(SINE, &[], events);
    let bank = {
        let mut zones = vec![zone((0, 127), SINE, &stated)];
        // CC 17, linear from 0 up, onto vibLfoToPitch.
        zones[0]
            .modulators
            .push(modulator(0x0091, VIB_LFO_TO_PITCH, 50));
        one(zones)
    };
    let events = [control(0, 17, 127), on(0, 60, 127)];
    let [want, ..] = streams(node(bank), events, BLOCKS);
    assert_as(&got, &want, &plain);
}

#[test]
fn lfo_filter_depth_is_an_offset_of_the_modulation_lfos() {
    // 7FH is 2400 cents.
    let cutoff = amount(INITIAL_CUTOFF, 6_000);
    let got = played(SINE, &[cutoff], full(LFO_FILTER, 127));
    let stated = [cutoff, amount(MOD_LFO_TO_CUTOFF, 2_400)];
    let plain = played(SINE, &[cutoff], Vec::new());
    assert_as(&got, &played(SINE, &stated, Vec::new()), &plain);
}

#[test]
fn a_routed_channel_pressure_adds_to_the_banks_own() {
    // The bank's default modulator takes a full pressure to 50 cents of vibrato, and the setting
    // routes it to 600 more.
    let stated = [amount(VIB_LFO_TO_PITCH, 600)];
    let mut events = pressure_routed(&[(LFO_PITCH, 127)]);
    events.push(pressure(0, 127));
    assert_as(
        &played(SINE, &[], events),
        &played(SINE, &stated, vec![pressure(0, 127)]),
        &played(SINE, &stated, Vec::new()),
    );
}

/// The most and the least of `got` over `plain`, once the note is steady.
fn swing(got: &[f64], plain: &[f64]) -> (f64, f64) {
    got.iter()
        .zip(plain)
        .skip(2_000)
        .map(|(got, plain)| got / plain)
        .fold((0.0, f64::MAX), |(most, least), ratio| {
            (most.max(ratio), least.min(ratio))
        })
}

#[test]
fn lfo_amplitude_depth_swings_the_level_below_the_note() {
    let plain = played(HALF, &[], Vec::new());
    // 114 of 127 takes all but 13 of 127 away.
    let (most, least) = swing(&played(HALF, &[], full(LFO_AMPLITUDE, 114)), &plain);
    let left = 13.0 / 127.0;
    // The LFO is read every 64 frames, so the swing may fall short of its ends.
    assert!((0.94..=1.001).contains(&most), "{most}");
    assert!((left * 0.999..left * 1.06).contains(&least), "{least}");

    // The whole depth is a swing of 96 dB.
    let (most, least) = swing(&played(HALF, &[], full(LFO_AMPLITUDE, 127)), &plain);
    assert!((0.7..=1.001).contains(&most), "{most}");
    assert!(least < 1e-3, "{least}");
}

#[test]
fn a_routed_modulation_wheel_moves_no_vibrato() {
    let plain = played(SINE, &[], Vec::new());
    // An Amplitude Control of 40H changes nothing.
    let mut events = routed(1, &[(AMPLITUDE, 0x40)]);
    events.push(control(0, 1, 127));
    assert_eq!(played(SINE, &[], events), plain);
    assert_ne!(played(SINE, &[], vec![control(0, 1, 127)]), plain);

    // Nor does a wheel that was moved before it was routed.
    let mut events = vec![control(0, 1, 127)];
    events.extend(routed(1, &[(AMPLITUDE, 0x40)]));
    assert_eq!(played(SINE, &[], events), plain);
}

#[test]
fn a_routed_sound_controller_leaves_what_it_had_moved() {
    let bank = {
        let mut zones = vec![zone((0, 127), HALF, &[])];
        // CC 74, linear from -1 to 1, onto initialAttenuation, 200 centibels.
        zones[0].modulators.push(modulator(0x02CA, 48, 200));
        one(zones)
    };
    let play = |events: Vec<Timed<Ump>>| {
        let events = events.into_iter().chain([on(0, 60, 127)]);
        let [left, ..] = streams(node(bank.clone()), events, BLOCKS);
        left
    };
    let middle = play(vec![control(0, 74, 64)]);
    assert_ne!(play(vec![control(0, 74, 127)]), middle);
    let mut events = vec![control(0, 74, 127)];
    events.extend(routed(74, &[(AMPLITUDE, 0x40)]));
    assert_eq!(play(events), middle);
}

/// General MIDI 2 section 4.6.2: a routed controller reads at the channel's start value, which
/// for volume is 100 and for the reverb send 40.
#[test]
fn a_routed_controller_reads_at_the_channels_start_value() {
    let bank = one(vec![zone((0, 127), HALF, &[])]);
    let play = |events: Vec<Timed<Ump>>| {
        let events = events.into_iter().chain([on(0, 60, 127)]);
        streams(node(bank.clone()), events, BLOCKS)
    };
    let plain = play(Vec::new());
    for (number, moved) in [(7, 40), (91, 127)] {
        assert_ne!(play(vec![control(0, number, moved)]), plain, "CC {number}");
        let mut events = vec![control(0, number, moved)];
        events.extend(routed(number, &[(AMPLITUDE, 0x40)]));
        assert_eq!(play(events), plain, "CC {number} routed");
    }
}
