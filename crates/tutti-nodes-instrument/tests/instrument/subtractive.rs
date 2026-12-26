//! The subtractive voice: the spectra of its waves, its two oscillators and their unison, each
//! term of its cutoff, its filter's responses and its envelopes, its noise, its LFO and its notes'
//! own controllers, all through the instrument that plays it.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use crate::keys::address;
use crate::support::{control, frequency, off, on, rules, sent, streams};
use crate::synth::component;
use tutti_events::Timed;
use tutti_nodes_contract::Instance;
use tutti_nodes_contract::midi::{midi1_ump, note_number, pitch_bend, timed};
use tutti_nodes_instrument::{
    Instrument, LadderFilter, LadderSaturation, LadderType, LfoShape, MelodicPatch, NoiseColour,
    SubtractiveControls, SubtractiveVoice, SvfFilter, SvfResponse, Unison, UnisonCopies,
    VoiceFilter, Wave,
};
use tutti_param::Controls;
use tutti_ump::Ump;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::{ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_ump::reserved::MaybeReserved;
use tutti_units::{Cents, Drive, Hz, Normalized, Q, Resonance, Seconds};

const RATE: f64 = 48_000.0;

/// A5, the note most of these play: 880 Hz.
const KEY: u8 = 81;

/// The gain of a two-pole section at its cutoff `q`, and `w` the frequency over the cutoff, both
/// prewarped by the bilinear transform: the denominator all four responses share.
fn section(cutoff: f64, q: f64) -> (f64, f64) {
    let w = (PI * 880.0 / RATE).tan() / (PI * cutoff / RATE).tan();
    (w, 1.0 / f64::hypot(1.0 - w * w, w / q))
}

/// The gain at 880 Hz of the low-pass at `cutoff`, with no peak.
fn low_pass(cutoff: f64) -> f64 {
    section(cutoff, FRAC_1_SQRT_2).1
}

/// A flat amplitude envelope, a sine, and the cutoff at `cutoff`.
fn sine<F: VoiceFilter>(cutoff: f64) -> impl Fn(&SubtractiveControls<F>) {
    move |controls| {
        controls.wave_1.store(Wave::Sine);
        controls.cutoff.store(Hz::new(cutoff));
    }
}

/// `voice` with `set` made to its cells, over a flat amplitude envelope, playing `events` on as
/// many voices as `polyphony`.
fn built<F: VoiceFilter>(
    (voice, controls): (SubtractiveVoice<F>, SubtractiveControls<F>),
    polyphony: usize,
    set: impl FnOnce(&SubtractiveControls<F>),
    events: Vec<Timed<Ump>>,
) -> (Instance<f64>, SubtractiveControls<F>) {
    controls.amplitude_envelope.attack.store(Seconds::new(0.0));
    controls.amplitude_envelope.sustain.store(Normalized::MAX);
    set(&controls);
    let (node, _) = Instrument::new(rules(polyphony), MelodicPatch, voice);
    (Instance::new(node).with_events(0, events), controls)
}

/// [`built`] with the state variable filter.
fn made(
    set: impl FnOnce(&SubtractiveControls<SvfFilter>),
    events: Vec<Timed<Ump>>,
) -> (Instance<f64>, SubtractiveControls<SvfFilter>) {
    built(SubtractiveVoice::new(SvfFilter), 4, set, events)
}

/// The left stream of `seconds` of `instance`.
fn left(instance: Instance<f64>, seconds: f64) -> Vec<f64> {
    let [left, _] = streams(instance, (seconds * RATE / 64.0).ceil() as usize);
    left
}

/// The left stream of `seconds` of the voice with `set`, playing `events`.
fn played(
    set: impl FnOnce(&SubtractiveControls<SvfFilter>),
    events: Vec<Timed<Ump>>,
    seconds: f64,
) -> Vec<f64> {
    left(made(set, events).0, seconds)
}

/// The amplitude at `hz` over the second after the first.
fn steady(stream: &[f64], hz: f64) -> f64 {
    component(&stream[48_000..96_000], hz)
}

/// The steady amplitude of A5 with `set`.
fn level(set: impl FnOnce(&SubtractiveControls<SvfFilter>), events: Vec<Timed<Ump>>) -> f64 {
    let mut all = events;
    all.push(on(0, KEY));
    steady(&played(set, all, 2.0), 880.0)
}

fn peak(stream: &[f64]) -> f64 {
    stream.iter().fold(0.0, |most, y| most.max(y.abs()))
}

fn assert_ratio(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got / want - 1.0).abs() < bound,
        "{what}: got {got}, want {want}"
    );
}

/// The Fourier series of the waves at A2, 110 Hz, with the filter open: a saw's harmonic `k` is
/// `1 / k` of its first, a pulse of width `w`'s `|sin(pi k w)| / (k sin(pi w))`, a triangle's
/// `1 / k^2` for an odd `k` and none for an even one, and a sine has no other. A pulse of a
/// quarter has no mean.
#[test]
fn the_waves_have_the_harmonics_of_their_series() {
    let of = |wave: Wave| {
        let open = move |controls: &SubtractiveControls<SvfFilter>| {
            controls.wave_1.store(wave);
            controls.pulse_width_1.store(Normalized::new(0.25).unwrap());
            controls.cutoff.store(Hz::new(1.0e9));
        };
        played(open, vec![on(0, 45)], 2.0)
    };
    let pulse = |k: f64| (PI * k * 0.25).sin().abs() / (k * (PI * 0.25).sin());
    let triangle = |k: f64| if k % 2.0 == 1.0 { 1.0 / (k * k) } else { 0.0 };
    let series: [(Wave, &dyn Fn(f64) -> f64); 4] = [
        (Wave::Saw, &|k| 1.0 / k),
        (Wave::Pulse, &pulse),
        (Wave::Triangle, &triangle),
        (Wave::Sine, &|k| if k == 1.0 { 1.0 } else { 0.0 }),
    ];
    for (wave, series) in series {
        let stream = of(wave);
        let first = steady(&stream, 110.0);
        assert!(first > 0.05, "{wave:?} sounds: {first}");
        for k in 2..=6 {
            let got = steady(&stream, 110.0 * f64::from(k)) / first;
            let want = series(f64::from(k));
            assert!(
                (got - want).abs() < 2e-3,
                "{wave:?}, harmonic {k}: {got}, want {want}"
            );
        }
        let mean = stream[48_000..96_000].iter().sum::<f64>() / 48_000.0;
        assert!(mean.abs() < 1e-3 * first, "{wave:?}: a mean of {mean}");
    }
}

/// The pitch is equal temperament with A4 at 440 Hz, moved by the channel's pitch.
#[test]
fn a_note_sounds_at_its_keys_frequency_moved_by_the_bend() {
    let at = |events| frequency(&played(sine(2_000.0), events, 2.0)[48_000..]);
    assert_ratio(at(vec![on(0, 69)]), 440.0, 1e-5, "A4");
    let bent = vec![sent(0, pitch_bend(u32::MAX)), on(0, 69)];
    assert_ratio(at(bent), 440.0 * (2.0_f64 / 12.0).exp2(), 1e-5, "bent up");
}

/// Each term of the cutoff sum, in cents, measured on a sine through the low-pass.
#[test]
fn each_term_moves_the_cutoff_by_its_cents() {
    let resting = level(sine(220.0), vec![]);
    let check = |got: f64, cents: f64, what: &str| {
        let want = low_pass(220.0 * (cents / 1200.0).exp2()) / low_pass(220.0);
        assert_ratio(got / resting, want, 3e-3, what);
    };
    for (key_track, cents) in [(1.0, 2_100.0), (0.5, 1_050.0)] {
        let tracked = |controls: &SubtractiveControls<SvfFilter>| {
            sine(220.0)(controls);
            controls
                .key_track
                .store(Normalized::new(key_track).unwrap());
        };
        check(level(tracked, vec![]), cents, "key tracking about C4");
    }
    for (amount, cents) in [(2_400.0, 1_200.0), (-2_400.0, -1_200.0)] {
        let enveloped = |controls: &SubtractiveControls<SvfFilter>| {
            sine(220.0)(controls);
            controls.envelope_amount.store(Cents::new(amount));
            controls
                .filter_envelope
                .sustain
                .store(Normalized::new(0.5).unwrap());
        };
        check(level(enveloped, vec![]), cents, "the filter's envelope");
    }
    let touched = |controls: &SubtractiveControls<SvfFilter>| {
        sine(220.0)(controls);
        controls.velocity_amount.store(Cents::new(4_800.0));
    };
    let velocity = f64::from(0x8000_u16) / f64::from(u16::MAX);
    check(
        level(touched, vec![]),
        4_800.0 * (velocity - 1.0),
        "the velocity",
    );
    for (value, cents) in [(127, 4_800.0), (32, -2_400.0)] {
        let got = level(sine(220.0), vec![control(0, 74, value)]);
        check(got, cents, "Brightness");
    }
}

/// The LFO sweeps the cutoff by the depth a destination routes to it: at the top of its wave up,
/// at the bottom down. Channel Pressure at 127 with a range of 40H is one octave either way.
#[test]
fn a_routed_lfo_depth_sweeps_the_cutoff() {
    let mut events = crate::destinations::pressure_to(&[(crate::destinations::LFO_FILTER, 64)]);
    events.push(crate::destinations::pressure(0, 127));
    events.push(on(0, KEY));
    let stream = played(sine(440.0), events, 1.0);
    // Five hertz: the top of the sine at a quarter of 9600 frames, the bottom at three quarters.
    let around = |frame: usize| peak(&stream[frame - 40..frame + 40]);
    let got = around(9_600 * 4 + 2_400) / around(9_600 * 4 + 7_200);
    // A range of 0 to 127 is 0 to 2400 cents (section 4.6, LFO Filter Depth).
    let up = 2_400.0_f64 * 64.0 / 127.0 / 1_200.0;
    let want = low_pass(440.0 * up.exp2()) / low_pass(440.0 * (-up).exp2());
    assert_ratio(got, want, 0.05, "the sweep from bottom to top");
}

/// At the cutoff the low-pass and the high-pass have the gain of the Q and the band-pass 1,
/// and the notch none; away from it the high-pass falls below the cutoff.
#[test]
fn the_responses_of_the_filter_are_those_of_its_section() {
    let with = |response: SvfResponse, q: f64, cutoff: f64| {
        let set = move |controls: &SubtractiveControls<SvfFilter>| {
            sine(cutoff)(controls);
            controls.filter.response.store(response);
            controls.filter.q.store(Q::clamped(q));
        };
        level(set, vec![])
    };
    let low = with(SvfResponse::LowPass, 4.0, 880.0);
    let resting = level(sine(880.0), vec![]);
    assert_ratio(low / resting, 4.0 / FRAC_1_SQRT_2, 1e-3, "the Q");
    let high = with(SvfResponse::HighPass, 4.0, 880.0);
    assert_ratio(high / low, 1.0, 1e-3, "high-pass at the cutoff");
    let band = with(SvfResponse::BandPass, 4.0, 880.0);
    assert_ratio(band / low, 0.25, 1e-3, "band-pass at the cutoff");
    let notch = with(SvfResponse::Notch, 4.0, 880.0);
    assert!(notch < 1e-3 * low, "the notch passes {notch}");
    let (w, shared) = section(3_520.0, 4.0);
    let below = with(SvfResponse::HighPass, 4.0, 3_520.0);
    assert_ratio(below / low, w * w * shared / 4.0, 3e-3, "high-pass below");
}

/// Sound Controller 2 multiplies the quality factor by `16^x`.
#[test]
fn harmonic_intensity_multiplies_the_quality() {
    let resting = level(sine(880.0), vec![]);
    let most = level(sine(880.0), vec![control(0, 71, 127)]);
    assert_ratio(most / resting, 16.0, 1e-3, "CC 71 at 127");
}

/// Sound Controller 4 at 127 makes the attack of both envelopes sixteen times as long: 0.05 s
/// of filter attack is 0.8 s, so at 0.4 s the cutoff is half of its 4800 cents up.
#[test]
fn an_attack_time_moves_the_filters_envelope_too() {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        sine(220.0)(controls);
        controls.envelope_amount.store(Cents::new(4_800.0));
        controls.filter_envelope.attack.store(Seconds::new(0.05));
        controls.filter_envelope.sustain.store(Normalized::MAX);
    };
    let stream = played(set, vec![control(0, 73, 127), on(0, KEY)], 2.0);
    let got = peak(&stream[19_170..19_230]) / peak(&stream[72_000..73_000]);
    let want = low_pass(880.0) / low_pass(3_520.0);
    assert_ratio(got, want, 0.02, "half way through the attack");
}

/// A cutoff written under a note is reached in a straight line over 5 ms: half way the filter is
/// at the mean of the two cutoffs, not at the one written.
#[test]
fn a_cutoff_written_under_a_note_moves_in_a_straight_line() {
    let (instance, controls) = made(sine(3_520.0), vec![on(0, KEY)]);
    let instance = instance.with_tweak_at(48_000, move || controls.cutoff.store(Hz::new(220.0)));
    let stream = left(instance, 2.0);
    let before = peak(&stream[47_000..48_000]);
    // The grid's lag of 16 frames after half of 240.
    let half = peak(&stream[48_106..48_166]);
    assert_ratio(
        half / before,
        low_pass(1_870.0) / low_pass(3_520.0),
        0.08,
        "half way",
    );
    let after = component(&stream[72_000..96_000], 880.0) / before;
    assert_ratio(after, low_pass(220.0) / low_pass(3_520.0), 3e-3, "there");
}

/// A change of response is reached over 5 ms with no step in the output, and a second one
/// written during it starts when it ends.
#[test]
fn a_response_written_under_a_note_moves_over_the_ramp() {
    let (instance, controls) = made(sine(220.0), vec![on(0, KEY)]);
    let again = controls.clone();
    let instance = instance
        .with_tweak_at(48_000, move || {
            controls.filter.response.store(SvfResponse::HighPass);
        })
        .with_tweak_at(48_064, move || {
            again.filter.response.store(SvfResponse::LowPass);
        });
    let stream = left(instance, 2.0);
    let low = peak(&stream[47_000..48_000]);
    let (w, _) = section(220.0, FRAC_1_SQRT_2);
    // Half way, with the grid's lag, the output is the mean of the two responses' mixes of one
    // state: over a cycle about that frame, `(w^2 - 1) / 2` of the low-pass.
    let half = component(&stream[48_109..48_164], 880.0) / low;
    assert_ratio(half, (w * w - 1.0) / 2.0, 0.08, "half way");
    // The first change ends 240 frames after it starts, whole, before the second begins.
    let top = peak(&stream[48_228..48_292]);
    assert!(top > 0.8 * w * w * low, "the high-pass is reached: {top}");
    let steepest = stream[47_000..50_000]
        .windows(2)
        .fold(0.0_f64, |most, pair| most.max((pair[1] - pair[0]).abs()));
    let slope = w * w * low * 2.0 * PI * 880.0 / RATE;
    assert!(steepest < 1.3 * slope, "a step of {steepest}, over {slope}");
    let back = peak(&stream[60_000..61_000]);
    assert_ratio(back, low, 1e-3, "and the low-pass after it");
}

/// A cutoff that is not a number leaves the one before it.
#[test]
fn a_cutoff_that_is_not_finite_is_not_taken() {
    let (instance, controls) = made(sine(880.0), vec![on(0, KEY)]);
    let again = controls.clone();
    let instance = instance
        .with_tweak_at(4_800, move || controls.cutoff.store(Hz::new(f64::NAN)))
        .with_tweak_at(9_600, move || again.cutoff.store(Hz::new(f64::INFINITY)));
    let stream = left(instance, 2.0);
    let before = peak(&stream[3_000..4_800]);
    assert_ratio(peak(&stream[90_000..96_000]), before, 1e-3, "unmoved");
}

/// A wave written under a note is faded into over 5 ms. The sine and the triangle read one
/// phase a quarter cycle apart in their fundamentals, `sin` and `8 / pi^2` of `cos`, so half way
/// the fundamental is `hypot(1, 8 / pi^2) / 2` of the sine's. A second wave written during the
/// fade starts when it ends, so the output has no step.
#[test]
fn a_wave_written_under_a_note_fades_in() {
    let (instance, controls) = made(sine(1.0e9), vec![on(0, KEY)]);
    let again = controls.clone();
    let instance = instance
        .with_tweak_at(48_000, move || controls.wave_1.store(Wave::Triangle))
        .with_tweak_at(48_064, move || again.wave_1.store(Wave::Sine));
    let stream = left(instance, 2.0);
    let before = component(&stream[46_200..47_400], 880.0);
    let triangle = 8.0 / (PI * PI);
    let half = component(&stream[48_093..48_148], 880.0) / before;
    assert_ratio(half, f64::hypot(1.0, triangle) / 2.0, 0.08, "half way");
    let steepest = stream[47_000..50_000]
        .windows(2)
        .fold(0.0_f64, |most, pair| most.max((pair[1] - pair[0]).abs()));
    let slope = before * 2.0 * PI * 880.0 / RATE;
    assert!(steepest < 1.3 * slope, "a step of {steepest}, over {slope}");
    let back = component(&stream[60_000..72_000], 880.0);
    assert_ratio(back, before, 1e-3, "and the sine after it");
}

/// The second oscillator has its own wave, width and level, and is `tune_2` from the first: a
/// fifth of 700 cents at half the level, then written an octave up under the note.
#[test]
fn the_second_oscillator_is_tuned_over_the_first() {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        sine(1.0e9)(controls);
        controls.wave_2.store(Wave::Sine);
        controls.tune_2.store(Cents::new(700.0));
        controls.level_2.store(Normalized::new(0.5).unwrap());
    };
    let (instance, controls) = made(set, vec![on(0, 69)]);
    let octave = controls.clone();
    let instance = instance.with_tweak_at(96_000, move || octave.tune_2.store(Cents::new(1_200.0)));
    let stream = left(instance, 4.0);
    let fifth = 440.0 * (7.0_f64 / 12.0).exp2();
    let first = steady(&stream, 440.0);
    let second = steady(&stream, fifth) / first;
    assert_ratio(second, 0.5, 1e-2, "the fifth");
    let written = &stream[144_000..192_000];
    assert_ratio(component(written, 880.0) / first, 0.5, 1e-2, "the octave");
    assert!(component(written, fifth) / first < 1e-2, "no fifth is left");

    let pulse = |controls: &SubtractiveControls<SvfFilter>| {
        controls.cutoff.store(Hz::new(1.0e9));
        controls.level_1.store(Normalized::MIN);
        controls.level_2.store(Normalized::MAX);
        controls.wave_2.store(Wave::Pulse);
        controls.pulse_width_2.store(Normalized::new(0.25).unwrap());
    };
    let stream = played(pulse, vec![on(0, 45)], 2.0);
    // `|sin(pi k w)| / (k sin(pi w))` at `w` a quarter and `k` two.
    let harmonic = steady(&stream, 220.0) / steady(&stream, 110.0);
    assert_ratio(harmonic, FRAC_1_SQRT_2, 1e-2, "its own width");
}

/// A voice of `copies` copies, spaced evenly, playing `events`, its cells as `set` makes them,
/// with `seed`.
fn unison(
    copies: u8,
    seed: u64,
    polyphony: usize,
    set: impl FnOnce(&SubtractiveControls<SvfFilter>),
    events: Vec<Timed<Ump>>,
) -> (Instance<f64>, SubtractiveControls<SvfFilter>) {
    let law = Unison::even(UnisonCopies::new(copies).unwrap());
    let (voice, controls) = SubtractiveVoice::new(SvfFilter);
    let voice = voice.with_unison(law).with_seed(seed);
    built((voice, controls), polyphony, set, events)
}

/// Both streams of `seconds` of `instance`.
fn sides(instance: Instance<f64>, seconds: f64) -> [Vec<f64>; 2] {
    streams(instance, (seconds * RATE / 64.0).ceil() as usize)
}

/// Three copies of a sine at A5, `detune` cents either side, `spread` apart and the outer ones at
/// `blend` of the middle.
fn three(detune: f64, spread: f64, blend: f64) -> impl Fn(&SubtractiveControls<SvfFilter>) {
    move |controls| {
        sine(1.0e9)(controls);
        controls.detune.store(Cents::new(detune));
        controls.spread.store(Normalized::new(spread).unwrap());
        controls.blend.store(Normalized::new(blend).unwrap());
    }
}

/// The components of a second of `stream` from `start` at A5 and 100 cents under and over it.
fn around(stream: &[f64], start: usize) -> [f64; 3] {
    let second = &stream[start..start + 48_000];
    [-100.0, 0.0, 100.0].map(|cents: f64| component(second, 880.0 * (cents / 1200.0).exp2()))
}

/// The even law: the copies are a detune either side of the note, the outer ones at `blend` of
/// the middle, and the squares of the gains sum to 1, so the middle one of three at a blend of a
/// half is `1 / sqrt(1.5)` of a voice of one copy. A spread of 0 leaves the sides alike.
#[test]
fn the_copies_of_a_unison_are_detuned_and_blended() {
    let alone = level(sine(1.0e9), vec![]);
    let (instance, _) = unison(3, 0, 4, three(100.0, 0.0, 0.5), vec![on(0, KEY)]);
    let [left, right] = sides(instance, 2.0);
    let [under, middle, over] = around(&left, 48_000);
    assert_ratio(
        middle / alone,
        1.0 / 1.5_f64.sqrt(),
        1e-2,
        "the middle copy",
    );
    assert_ratio(under / middle, 0.5, 2e-2, "the copy under");
    assert_ratio(over / middle, 0.5, 2e-2, "the copy over");
    let apart = left
        .iter()
        .zip(&right)
        .fold(0.0_f64, |most, (l, r)| most.max((l - r).abs()));
    assert!(apart < 1e-9, "the sides differ by {apart}");
}

/// A spread of 1 puts the outer copies hard to either side, each through a filter of its own: a
/// side has the middle copy, 3 dB down by the constant-power law, and the one copy whole.
#[test]
fn the_copies_of_a_unison_stand_apart() {
    let (instance, _) = unison(3, 0, 4, three(100.0, 1.0, 1.0), vec![on(0, KEY)]);
    let [left, right] = sides(instance, 2.0);
    let [under, middle, over] = around(&left, 48_000);
    assert_ratio(under / middle, 2.0_f64.sqrt(), 2e-2, "left");
    assert!(over / middle < 1e-2, "the copy over on the left: {over}");
    let [under, middle, over] = around(&right, 48_000);
    assert_ratio(over / middle, 2.0_f64.sqrt(), 2e-2, "right");
    assert!(
        under / middle < 1e-2,
        "the copy under on the right: {under}"
    );
}

/// The detune, spread and blend written under a note move it.
#[test]
fn the_cells_of_a_unison_reach_a_sounding_note() {
    let (instance, controls) = unison(3, 0, 4, three(0.0, 0.0, 0.0), vec![on(0, KEY)]);
    let instance = instance.with_tweak_at(4_800, move || three(100.0, 1.0, 1.0)(&controls));
    let [left, _] = sides(instance, 2.0);
    let [under, middle, over] = around(&left, 48_000);
    assert_ratio(
        under / middle,
        2.0_f64.sqrt(),
        2e-2,
        "detuned, blended and spread",
    );
    assert!(over / middle < 1e-2, "the copy over on the left: {over}");
}

/// The channel's Pan balances the two sides of a unison.
#[test]
fn the_channels_pan_balances_a_unison() {
    let events = vec![control(0, 10, 127), on(0, KEY)];
    let (instance, _) = unison(3, 0, 4, three(100.0, 1.0, 1.0), events);
    let [left, right] = sides(instance, 1.0);
    assert!(peak(&left) < 1e-9, "left: {}", peak(&left));
    assert!(peak(&right) > 0.05, "right: {}", peak(&right));
}

/// The noise is in the middle of a unison: each side is what a voice of one copy gives it.
#[test]
fn the_noise_of_a_unison_is_in_the_middle() {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        controls.cutoff.store(Hz::new(1.0e9));
        controls.level_1.store(Normalized::MIN);
        controls.noise.store(Normalized::MAX);
    };
    let alone = played(set, vec![on(0, 45)], 0.5);
    let [left, right] = sides(unison(3, 0, 4, set, vec![on(0, 45)]).0, 0.5);
    assert!(peak(&alone) > 0.1, "it sounds");
    for side in [left, right] {
        let apart = alone
            .iter()
            .zip(&side)
            .fold(0.0_f64, |most, (a, b)| most.max((a - b).abs()));
        assert!(apart < 1e-6, "off a voice of one copy by {apart}");
    }
}

/// The frames a note of `voice` gives and those the next note of its key gives, on one voice.
fn two_notes(copies: u8, seed: u64) -> [Vec<f64>; 2] {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        three(0.0, 0.0, 1.0)(controls);
        controls
            .amplitude_envelope
            .release
            .store(Seconds::new(0.01));
    };
    let events = vec![on(0, KEY), off(9_600, KEY), on(19_200, KEY)];
    let [left, _] = sides(unison(copies, seed, 1, set, events).0, 0.6);
    [left[..9_600].to_vec(), left[19_200..28_800].to_vec()]
}

/// One copy starts its cycle where its note starts. The copies of a unison start at random
/// places that follow from the seed and the note: two notes of a key differ, and the same seed
/// gives the same frames.
#[test]
fn the_copies_of_a_unison_start_at_random_places() {
    let apart = |a: &[f64], b: &[f64]| {
        a.iter()
            .zip(b)
            .fold(0.0_f64, |most, (a, b)| most.max((a - b).abs()))
    };
    let [first, second] = two_notes(1, 0);
    assert!(apart(&first, &second) < 1e-9, "one copy starts alike");
    let [first, second] = two_notes(3, 0);
    assert!(
        apart(&first, &second) > 1e-2,
        "two notes of a unison do not"
    );
    let [again, _] = two_notes(3, 0);
    assert_eq!(first, again, "one seed, the same frames");
    let [other, _] = two_notes(3, 1);
    assert!(apart(&first, &other) > 1e-2, "another seed, other frames");
}

/// A voice is under 4 KiB, so a polyphony of them stays in the caches.
#[test]
fn a_voice_is_under_four_kilobytes() {
    for size in [
        size_of::<SubtractiveVoice<SvfFilter>>(),
        size_of::<SubtractiveVoice<LadderFilter>>(),
    ] {
        assert!(size < 4_096, "{size} bytes");
    }
}

/// The ladder of `ladder_type` and `saturation`.
fn ladder(
    ladder_type: LadderType,
    saturation: LadderSaturation,
) -> (
    SubtractiveVoice<LadderFilter>,
    SubtractiveControls<LadderFilter>,
) {
    SubtractiveVoice::new(LadderFilter {
        ladder_type,
        saturation,
    })
}

/// The steady amplitude of `key` through a linear ladder of `ladder_type`, its cells set by
/// `set`, after `events`.
fn through_ladder(
    ladder_type: LadderType,
    key: u8,
    set: impl FnOnce(&SubtractiveControls<LadderFilter>),
    mut events: Vec<Timed<Ump>>,
) -> f64 {
    events.push(on(0, key));
    let voice = ladder(ladder_type, LadderSaturation::Linear);
    let stream = left(built(voice, 4, set, events).0, 2.0);
    steady(&stream, 440.0 * ((f64::from(key) - 69.0) / 12.0).exp2())
}

/// The four taps of the ladder, 12 and 24 dB an octave, low and high: with `w` the frequency
/// over the cutoff, `1 / (1 + w^2)` and its square, and the same times `w^2` and `w^4`.
#[test]
fn the_taps_of_the_ladder_fall_12_and_24_db_an_octave() {
    let open = through_ladder(LadderType::LP24, KEY, sine(1.0e9), vec![]);
    let (w, _) = section(220.0, 1.0);
    let part = 1.0 / (1.0 + w * w);
    for (ladder_type, want) in [
        (LadderType::LP12, part),
        (LadderType::LP24, part * part),
        (LadderType::HP12, w * w * part),
        (LadderType::HP24, w.powi(4) * part * part),
    ] {
        let got = through_ladder(ladder_type, KEY, sine(220.0), vec![]) / open;
        assert_ratio(got, want, 5e-3, "the tap");
    }
}

/// At the cutoff the ladder's gain is `1 / (4 (1 - r))`, and below it `1 / (1 + 4 r)`. CC 71
/// moves `r` toward 1 by `x` above the centre and toward 0 below it.
#[test]
fn the_resonance_of_the_ladder_is_its_feedback() {
    let at = |resonance: f64, events: Vec<Timed<Ump>>| {
        let set = move |controls: &SubtractiveControls<LadderFilter>| {
            sine(880.0)(controls);
            let resonance = Resonance::new(resonance).unwrap();
            controls.filter.resonance.store(resonance);
        };
        through_ladder(LadderType::LP24, KEY, set, events)
    };
    let gain = |r: f64| 1.0 / (4.0 * (1.0 - r));
    let none = at(0.0, vec![]);
    assert_ratio(at(0.5, vec![]) / none, gain(0.5) / gain(0.0), 3e-3, "r 0.5");
    // At 0.6, so the room above and the resonance itself differ.
    let raised = 0.6 + 32.0 / 63.0 * 0.4;
    let above = at(0.6, vec![control(0, 71, 96)]) / none;
    assert_ratio(above, gain(raised) / gain(0.0), 0.02, "CC 71 at 96");
    let below = at(0.6, vec![control(0, 71, 32)]) / none;
    assert_ratio(below, gain(0.3) / gain(0.0), 3e-3, "CC 71 at 32");

    let low = |resonance: f64| {
        let set = move |controls: &SubtractiveControls<LadderFilter>| {
            sine(2_000.0)(controls);
            let resonance = Resonance::new(resonance).unwrap();
            controls.filter.resonance.store(resonance);
        };
        through_ladder(LadderType::LP24, 33, set, vec![])
    };
    assert_ratio(low(0.5) / low(0.0), 1.0 / 3.0, 5e-3, "below the cutoff");
}

/// The drive is the gain into the ladder's loop, and the saturators bound a loud one: one at the
/// input bounds it once, one at every stage more.
#[test]
fn a_driven_ladder_saturates_where_it_says() {
    let peak_of = |saturation: LadderSaturation, drive: f64| {
        let set = move |controls: &SubtractiveControls<LadderFilter>| {
            sine(1.0e9)(controls);
            controls.filter.drive.store(Drive::new(drive));
        };
        let voice = ladder(LadderType::LP24, saturation);
        peak(&left(built(voice, 4, set, vec![on(0, 45)]).0, 1.0)[24_000..])
    };
    let quiet = peak_of(LadderSaturation::Linear, 1.0);
    let loud = peak_of(LadderSaturation::Linear, 100.0);
    assert_ratio(loud / quiet, 100.0, 1e-3, "a linear drive");
    let unset = peak_of(LadderSaturation::Linear, f64::NAN);
    assert_ratio(unset / quiet, 1.0, 1e-3, "a drive that is not a number");
    let input = peak_of(LadderSaturation::Input, 100.0);
    assert!(
        input < 1.2 * quiet,
        "bounded at the input: {input}, {quiet}"
    );
    let staged = peak_of(LadderSaturation::PerStage, 100.0);
    assert!(
        staged < 0.85 * input,
        "bounded at each stage: {staged}, {input}"
    );
}

/// A drive written under a note is reached in a straight line over 5 ms.
#[test]
fn a_drive_written_under_a_note_moves_in_a_straight_line() {
    let voice = ladder(LadderType::LP24, LadderSaturation::Linear);
    let (instance, controls) = built(voice, 4, sine(1.0e9), vec![on(0, KEY)]);
    let instance = instance.with_tweak_at(48_000, move || {
        controls.filter.drive.store(Drive::new(3.0));
    });
    let stream = left(instance, 2.0);
    let before = component(&stream[46_900..48_000], 880.0);
    let half = component(&stream[48_109..48_164], 880.0) / before;
    assert_ratio(half, 2.0, 0.08, "half way");
    let there = component(&stream[72_000..96_000], 880.0) / before;
    assert_ratio(there, 3.0, 5e-3, "there");
}

/// The mean square of `stream`.
fn power(stream: &[f64]) -> f64 {
    stream.iter().map(|y| y * y).sum::<f64>() / stream.len() as f64
}

/// The mean square of the steps of `stream` over its own: 2 for white noise, far less for pink.
fn roughness(stream: &[f64]) -> f64 {
    let steps: Vec<f64> = stream.windows(2).map(|pair| pair[1] - pair[0]).collect();
    power(&steps) / power(stream)
}

/// A second of the noise alone through an open filter, of `colour`.
fn noise(colour: NoiseColour) -> Vec<f64> {
    let (voice, controls) = SubtractiveVoice::new(SvfFilter);
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        controls.cutoff.store(Hz::new(1.0e9));
        controls.level_1.store(Normalized::MIN);
        controls.noise.store(Normalized::MAX);
    };
    let voice = (voice.with_noise_colour(colour), controls);
    left(built(voice, 4, set, vec![on(0, 45)]).0, 2.0).split_off(48_000)
}

/// White noise is uniform from -1 to 1, a mean square of a third where a sine has a half, and
/// flat; pink noise falls with frequency.
#[test]
fn the_noise_is_white_or_pink() {
    let sine = played(sine(1.0e9), vec![on(0, 45)], 2.0);
    let white = noise(NoiseColour::White);
    let got = power(&white) / power(&sine[48_000..96_000]);
    assert_ratio(got, 2.0 / 3.0, 0.03, "white over a sine");
    assert_ratio(roughness(&white), 2.0, 0.03, "white");
    let pink = noise(NoiseColour::Pink);
    assert!(roughness(&pink) < 1.0, "pink: {}", roughness(&pink));
}

/// Each note of a voice has a stream of noise of its own.
#[test]
fn a_second_note_has_noise_of_its_own() {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        controls.cutoff.store(Hz::new(1.0e9));
        controls.level_1.store(Normalized::MIN);
        controls.noise.store(Normalized::MAX);
        controls
            .amplitude_envelope
            .release
            .store(Seconds::new(0.01));
    };
    let events = vec![on(0, 45), off(9_600, 45), on(19_200, 45)];
    let voice = SubtractiveVoice::new(SvfFilter);
    let stream = left(built(voice, 1, set, events).0, 1.0);
    let (first, second) = (&stream[..9_600], &stream[19_200..28_800]);
    let shared = first.iter().zip(second).map(|(a, b)| a * b).sum::<f64>() / 9_600.0;
    let alike = shared / f64::sqrt(power(first) * power(second));
    assert!(alike.abs() < 0.1, "two notes alike: {alike}");
}

/// The mixer's level of the oscillator is a gain into the filter.
#[test]
fn the_mix_scales_the_oscillator() {
    let half = |controls: &SubtractiveControls<SvfFilter>| {
        sine(2_000.0)(controls);
        controls.level_1.store(Normalized::new(0.5).unwrap());
    };
    let got = level(half, vec![]) / level(sine(2_000.0), vec![]);
    assert_ratio(got, 0.5, 1e-3, "half the level");
}

fn per_note(controller: RegisteredPerNoteController, value: u32) -> Timed<Ump> {
    let message = ChannelVoice::RegisteredPerNoteController {
        note: note_number(KEY),
        controller: MaybeReserved::Value(controller),
        value: ControlValue::new(value),
    };
    sent(0, message)
}

/// Each of a note's own controllers: its pressure moves the cutoff by `pressure_amount`, its
/// Sound Controller 5 by 4800 cents either side of the centre, and its Volume the level by the
/// square law. Each is sent after the Note On.
#[test]
fn a_notes_own_controllers_move_its_cutoff_and_level() {
    let pressed = |controls: &SubtractiveControls<SvfFilter>| {
        sine(220.0)(controls);
        controls.pressure_amount.store(Cents::new(2_400.0));
    };
    let resting = level(sine(220.0), vec![]);
    let after = |message: Timed<Ump>, set: &dyn Fn(&SubtractiveControls<SvfFilter>)| {
        steady(&played(set, vec![on(0, KEY), message], 2.0), 880.0)
    };
    let pressure = ChannelVoice::PolyPressure {
        note: note_number(KEY),
        value: ControlValue::new(u32::MAX),
    };
    let got = after(sent(0, pressure), &pressed) / resting;
    assert_ratio(got, low_pass(880.0) / low_pass(220.0), 3e-3, "pressure");
    for (value, cents) in [(u32::MAX, 4_800.0_f64), (1 << 30, -2_400.0)] {
        let timbre = per_note(RegisteredPerNoteController::SoundController5, value);
        let got = after(timbre, &sine(220.0)) / resting;
        let want = low_pass(220.0 * (cents / 1_200.0).exp2()) / low_pass(220.0);
        assert_ratio(got, want, 3e-3, "timbre");
    }
    let volume = per_note(RegisteredPerNoteController::Volume, 1 << 31);
    let got = after(volume, &sine(220.0)) / resting;
    assert_ratio(got, 0.25, 1e-3, "volume at a half");
}

/// In an MPE zone a Member Channel's CC 74 moves its note's cutoff once: 127 is 4800 cents up.
#[test]
fn a_member_channels_brightness_moves_the_cutoff_once() {
    let member =
        |frame: u64, message: channel_voice::Message| timed(frame, midi1_ump(address(1), message));
    let play = |brightness: u8| {
        // The MPE Configuration Message: RPN 6 on channel 1 opens a zone of one Member.
        let mut events = vec![control(0, 101, 0), control(0, 100, 6), control(0, 6, 1)];
        events.push(member(
            0,
            channel_voice::Message::ControlChange {
                controller: ControllerNumber::new(74).unwrap(),
                value: U7::new(brightness).unwrap(),
            },
        ));
        events.push(member(
            0,
            channel_voice::Message::NoteOn {
                note: note_number(KEY),
                velocity: U7::new(64).unwrap(),
            },
        ));
        steady(&played(sine(55.0), events, 2.0), 880.0)
    };
    let got = play(127) / play(64);
    assert_ratio(got, low_pass(880.0) / low_pass(55.0), 3e-3, "CC 74 at 127");
}

/// The LFO of the cells has their rate and wave: at an eighth of a triangle's second it is half
/// way up, so a depth of 2400 cents is one octave, and at the half second it is back.
#[test]
fn the_lfo_sweeps_the_cutoff_by_its_rate_wave_and_depth() {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        sine(440.0)(controls);
        controls.lfo_rate.store(Hz::new(1.0));
        controls.lfo_wave.store(LfoShape::Triangle);
        controls.lfo_cutoff.store(Cents::new(2_400.0));
    };
    let stream = played(set, vec![on(0, KEY)], 1.0);
    let around = |frame: usize| peak(&stream[frame - 30..frame + 30]);
    let got = around(6_016) / around(24_016);
    assert_ratio(got, low_pass(880.0) / low_pass(440.0), 0.02, "an eighth in");
}

/// The LFO moves the pulse's width either side: at its top a width of a half is three quarters,
/// whose second harmonic is `1 / sqrt(2)` of its first, and at its middle there is none.
#[test]
fn the_lfo_sweeps_the_pulse_width() {
    let set = |controls: &SubtractiveControls<SvfFilter>| {
        controls.wave_1.store(Wave::Pulse);
        controls.cutoff.store(Hz::new(1.0e9));
        controls.lfo_rate.store(Hz::new(1.0));
        controls
            .lfo_pulse_width
            .store(Normalized::new(0.25).unwrap());
    };
    let stream = played(set, vec![on(0, KEY)], 1.0);
    let second = |centre: usize| {
        let window = &stream[centre - 1_200..centre + 1_200];
        component(window, 1_760.0) / component(window, 880.0)
    };
    let top = second(12_000);
    assert_ratio(top, std::f64::consts::FRAC_1_SQRT_2, 0.02, "at the top");
    let middle = second(24_000);
    assert!(middle < 0.05, "in the middle: {middle}");
}

/// The list has the parameters of the envelopes and of the filter that was chosen.
#[test]
fn the_controls_list_the_filter_and_the_envelopes_by_path() {
    let names = |controls: &dyn Controls| -> Vec<String> {
        let params = controls.params();
        params.iter().map(|param| param.name().to_owned()).collect()
    };
    let svf = names(&SubtractiveVoice::new(SvfFilter).1);
    for name in [
        "cutoff",
        "filter.q",
        "filter_envelope.attack",
        "amplitude_envelope.attack",
    ] {
        assert!(svf.iter().any(|listed| listed == name), "{name} in {svf:?}");
    }
    let ladder = names(&ladder(LadderType::LP24, LadderSaturation::Linear).1);
    assert!(ladder.iter().any(|name| name == "filter.drive"));
    assert!(!ladder.iter().any(|name| name == "filter.q"));
}
