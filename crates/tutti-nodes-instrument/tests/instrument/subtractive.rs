//! The subtractive voice: the spectra of its waves, each term of its cutoff, its filter's
//! responses and its envelopes, all through the instrument that plays it.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use crate::support::{control, frequency, off, on, rules, sent, streams};
use crate::synth::component;
use tutti_events::Timed;
use tutti_nodes_contract::Instance;
use tutti_nodes_contract::midi::pitch_bend;
use tutti_nodes_instrument::{
    Instrument, MelodicPatch, SubtractiveControls, SubtractiveVoice, SvfFilter, SvfResponse, Wave,
};
use tutti_ump::Ump;
use tutti_units::{Cents, Hz, Normalized, Q, Seconds};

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
fn sine(cutoff: f64) -> impl Fn(&SubtractiveControls<SvfFilter>) {
    move |controls| {
        controls.wave.store(Wave::Sine);
        controls.cutoff.store(Hz::new(cutoff));
    }
}

/// The voice with `set` made to its cells, over a flat amplitude envelope, playing `events`.
fn made(
    set: impl FnOnce(&SubtractiveControls<SvfFilter>),
    events: Vec<Timed<Ump>>,
) -> (Instance<f64>, SubtractiveControls<SvfFilter>) {
    let (voice, controls) = SubtractiveVoice::new(SvfFilter);
    controls.amplitude_envelope.attack.store(Seconds::new(0.0));
    controls.amplitude_envelope.sustain.store(Normalized::MAX);
    set(&controls);
    let (node, _) = Instrument::new(rules(4), MelodicPatch, voice);
    (Instance::new(node).with_events(0, events), controls)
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
            controls.wave.store(wave);
            controls.pulse_width.store(Normalized::new(0.25).unwrap());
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

/// A wave written under a note reaches the notes that start after it.
#[test]
fn a_wave_written_reaches_the_next_note() {
    let (instance, controls) = made(
        |controls| controls.cutoff.store(Hz::new(1.0e9)),
        vec![on(0, 45), off(96_000, 45), on(120_000, 57)],
    );
    let instance = instance.with_tweak_at(4_800, move || controls.wave.store(Wave::Sine));
    let stream = left(instance, 4.0);
    let saw = component(&stream[48_000..96_000], 220.0) / component(&stream[48_000..96_000], 110.0);
    assert_ratio(saw, 0.5, 1e-2, "the sounding note is still a saw");
    let next = &stream[144_000..192_000];
    let first = component(next, 220.0);
    assert!(first > 0.05, "the second note sounds: {first}");
    let second = component(next, 440.0) / first;
    assert!(second < 1e-3, "the next note is a sine: {second}");
}

/// A voice is under 4 KiB, so a polyphony of them stays in the caches.
#[test]
fn a_voice_is_under_four_kilobytes() {
    let size = size_of::<SubtractiveVoice<SvfFilter>>();
    assert!(size < 4_096, "{size} bytes");
}
