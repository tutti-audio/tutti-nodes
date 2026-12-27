//! Gain and fades: each frame is its sample times the factor of its place in the clip. At
//! 120 BPM a beat is 24 000 frames, and 0.1 s of fade is 4 800.

use crate::clip_test_setup::*;
use crate::drive::ClipValue;
use tutti_nodes_clip::tutti_dsp_interpolation::{Exponent, Law};
use tutti_nodes_clip::{CLIP_FADE, ClipAudio, ClipError, ClipFade};
use tutti_units::{BeatDuration, Gain, Seconds};

fn fade(seconds: f64, law: Law) -> ClipFade {
    ClipFade::new(Seconds::new(seconds), law)
}

/// The share of a fade `frames` long reached `at` frames into it.
fn share(at: usize, frames: usize) -> f64 {
    (at as f64 / frames as f64).min(1.0)
}

fn squared() -> Law {
    Law::PowerIn(Exponent::new(2.0).unwrap())
}

/// Half a beat of the ramp at gain 0.5, with a linear fade-in of 9 600 frames and a squared
/// fade-out of 4 800: each frame's factor, by its frame from the clip's first.
fn shaped() -> (ClipValue, impl Fn(usize) -> f64) {
    let value = ramp_clip(0.0)
        .with_length(BeatDuration::new(0.5))
        .with_gain(Gain::new(0.5))
        .with_fade_in(fade(0.2, Law::Linear))
        .with_fade_out(fade(0.1, squared()));
    let factor = |n: usize| {
        let out = share(12_000 - n.min(12_000), 4_800);
        0.5 * share(n, 9_600) * out * out
    };
    (value, factor)
}

/// The fades overlap between frames 7 200 and 9 600, where they multiply. Nothing is left
/// past the end to cut.
#[test]
fn each_frame_is_its_sample_times_the_gain_and_the_fades() {
    let (value, factor) = shaped();
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    setup.to(13_000);
    check(setup.mono_out(), 0..12_000, |n| ramp(n, 0) * factor(n));
    check(setup.mono_out(), 12_000..13_000, |_| 0.0);
}

/// After a seek into the clip and after a loop's wrap, the factor is that of the place in the
/// clip, not of the time since.
#[test]
fn a_seek_and_a_wrap_read_the_factor_of_the_place() {
    let (value, factor) = shaped();
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    setup.to(640);
    // To frame 8 000 of the clip, on frame 640.
    setup.roll_at(1.0 / 3.0);
    setup.to(2_000);
    check(setup.mono_out(), 704..2_000, |n| {
        ramp(n + 7_360, 0) * factor(n + 7_360)
    });

    let (value, factor) = shaped();
    let mut setup = ClipTestSetup::mono(looped(playing(0, 0.0), 0.0, 0.25), value);
    setup.to(13_000);
    check(setup.mono_out(), 6_064..12_000, |n| {
        ramp(n - 6_000, 0) * factor(n - 6_000)
    });
}

/// At a wrap in the middle of a fade-in, the old side goes on rising as the clip did past the
/// loop's end, and the new side starts at full over it.
#[test]
fn the_old_side_of_a_jump_goes_on_along_its_fade() {
    let value = ramp_clip(0.0).with_fade_in(fade(0.5, Law::Linear));
    let at = |n: usize| ramp(n, 0) * share(n, 24_000);
    let mut setup = ClipTestSetup::mono(looped(playing(0, 0.0), 0.0, 0.5), value);
    setup.to(12_100);
    check(setup.mono_out(), 11_900..12_000, at);
    check(setup.mono_out(), 12_000..12_064, |n| {
        tail(at(n), n - 12_000) + at(n - 12_000)
    });
}

/// A linear fade-out and a linear fade-in over the same frames sum to one.
#[test]
fn complementary_fades_sum_to_one() {
    let ones = || ClipAudio::Float(audio(40_000, 1, |_, _| 1.0f32));
    let first = clip(ones(), 0.0)
        .with_length(BeatDuration::new(1.0))
        .with_fade_out(fade(0.125, Law::Linear));
    let second = clip(ones(), 0.75).with_fade_in(fade(0.125, Law::Linear));
    let mut first = ClipTestSetup::mono(playing(0, 0.0), first);
    let mut second = ClipTestSetup::mono(playing(0, 0.0), second);
    first.to(30_000);
    second.to(30_000);
    // The fades are the 6 000 frames from 18 000 to 24 000.
    assert!((first.mono_out()[21_000] - 0.5).abs() < 1e-6);
    let sum: Vec<f64> = first
        .mono_out()
        .iter()
        .zip(second.mono_out())
        .map(|(a, b)| a + b)
        .collect();
    check(&sum, 0..30_000, |_| 1.0);
}

/// Plays a clip of ones from frame `opens`, gives it a gain of 0.25 on frame `at`, and checks
/// that the output goes there in steps of at most a 64th of the change.
fn gain_change(opens: usize, at: usize) {
    // One buffer: another would be another content, joined whatever the gain did.
    let take = audio(4_000, 1, |_, _| 1.0f32);
    let value = || clip(ClipAudio::Float(take.clone()), 0.0);
    let mut setup = ClipTestSetup::mono(playing(opens, 0.0), value());
    setup.to(at);
    setup
        .handle
        .set(value().with_gain(Gain::new(0.25)))
        .unwrap();
    setup.to(at + 400);
    let out = setup.mono_out();
    for n in opens + 1..at + 400 {
        let step = (out[n] - out[n - 1]).abs();
        assert!(step <= 0.75 / 64.0 + 1e-6, "frame {n}: a step of {step}");
    }
    assert!(out[at + 399] == 0.25);
}

/// In the middle of a clip, and on the clip's first frame, where a new side would enter at
/// full: a change of gain starts no new side.
#[test]
fn a_gain_change_is_crossfaded() {
    gain_change(0, 640);
    gain_change(640, 640);
}

#[test]
fn a_gain_and_a_fade_that_are_not_finite_are_refused() {
    let (value, _) = shaped();
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    let set = |setup: &mut ClipTestSetup<f32>, value| setup.handle.set(value).unwrap_err();
    assert_eq!(
        set(&mut setup, ramp_clip(0.0).with_gain(Gain::new(f64::NAN))),
        ClipError::Gain
    );
    for length in [-0.1, f64::INFINITY] {
        let value = ramp_clip(0.0).with_fade_in(fade(length, Law::Linear));
        assert_eq!(
            set(&mut setup, value),
            ClipError::FadeLength {
                length: Seconds::new(length)
            }
        );
    }
    let value = ramp_clip(0.0).with_fade_out(fade(0.1, Law::Linear));
    assert_eq!(set(&mut setup, value), ClipError::FadeOutWithoutEnd);
}

/// What a clip plays sounds on for `CLIP_FADE` frames from where it ends, and no longer.
#[test]
fn a_clip_is_silent_from_clip_fade_frames_after_what_it_plays_ends() {
    let fade = CLIP_FADE.get();
    let ends_at = |out: &[f64], at: usize| {
        assert!(out[at + fade - 2] != 0.0, "it sounds up to the fade's end");
        assert!(
            out[at + fade..].iter().all(|&x| x == 0.0),
            "and not past it"
        );
    };
    // Its own end, a beat after its start.
    let value = ramp_clip(1.0).with_length(BeatDuration::new(1.0));
    let mut setup = ClipTestSetup::mono(playing(0, 0.0), value);
    setup.to(2 * BEAT + 500);
    ends_at(setup.mono_out(), 2 * BEAT);
    // A stop of the transport.
    let mut setup = ClipTestSetup::mono(playing(0, 1.0), ramp_clip(1.0));
    setup.to(1_000);
    setup.stop_on(1.0);
    setup.to(1_500);
    ends_at(setup.mono_out(), 1_000);
}
