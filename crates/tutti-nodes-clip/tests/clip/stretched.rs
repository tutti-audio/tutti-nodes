//! A stretched clip: what it plays at a speed, when it is ready, and what each change costs. At
//! 120 BPM a beat is 24 000 frames.

use crate::clip_test_setup::*;
use crate::drive::{Built, ClipHandle, ClipValue, Keyed, memory_clip};
use arc_lend::Publisher;
use std::sync::Arc;
use tutti_buffers::ChannelMap;
use tutti_dsp_sample::SampleLayout;
use tutti_dsp_window::CosineWindow;
use tutti_nodes_clip::tutti_dsp_stft::{
    ColaGeometry, HopSize, StftGeometry, Transients, WindowLength,
};
use tutti_nodes_clip::{ClipAudio, ClipError, ClipMap, VocoderSettings};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, StopMode};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples, Seconds};

type Stretched = ClipTestSetup<f32, ClipHandle>;

fn settings() -> VocoderSettings {
    VocoderSettings::new()
}

/// A setup of a clip that keeps its pitch, whose work falls `offset` into the hop.
fn clip_test_setup_with_settings(
    at: Transport,
    settings: VocoderSettings,
    offset: u32,
) -> Stretched {
    let transport = Publisher::new(at);
    let (node, handle) = memory_clip(ChannelMap::MONO, &transport, Built::Kept(settings));
    ClipTestSetup::over(&mut Keyed::new(node, offset), handle, transport)
}

fn clip_test_setup(at: Transport, value: ClipValue) -> Stretched {
    let setup = clip_test_setup_with_settings(at, settings(), 1);
    setup.handle.set(value).unwrap();
    setup
}

/// The frames a unit-step fill lasts at the default window and hop: the five frames that lie over
/// the first output, two a hop.
const UNIT_STEP_FILL_FRAMES: usize = 768;

/// The frames of the source of most tests.
const FRAMES: usize = 40_000;

/// A tone of 750 Hz, a period of 64 frames.
fn tone(n: usize) -> f64 {
    0.5 * (n as f64 * std::f64::consts::TAU / 64.0).sin()
}

/// The tone under noise: what a phase vocoder returns only if every frame is placed.
fn rough(n: usize) -> f64 {
    let mixed = (n as u32 ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
    tone(n) + 0.25 * (f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5)
}

fn value(at: impl Fn(usize) -> f64, start: f64) -> ClipValue {
    let audio = ClipAudio::Float(audio(FRAMES, 1, |n, _| at(n) as f32));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    ClipValue::new(audio, layout, Beat::new(start))
}

/// Source seconds over clip seconds: a speed.
fn speed(speed: f64) -> TimeMap<Seconds> {
    TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    }])
    .unwrap()
}

#[track_caller]
fn near(out: &[f64], frames: std::ops::Range<usize>, within: f64, expected: impl Fn(usize) -> f64) {
    for n in frames {
        let want = expected(n);
        assert!(
            (out[n] - want).abs() < within,
            "frame {n}: {} where {want} is expected",
            out[n]
        );
    }
}

/// The largest step between two frames of `out`.
fn largest_step(out: &[f64]) -> f64 {
    out.windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f64::max)
}

/// The step of the tone itself: 2 pi / 64 of its amplitude, and room for the sides of a splice.
const STEP: f64 = 0.075;

/// At a speed of 1 the clip is its source on time, from its first frame: no latency, and nothing
/// lost at the start.
#[test]
fn at_speed_1_it_is_the_source_on_time() {
    let mut setup = clip_test_setup(playing(0, 0.0), value(rough, 0.25));
    setup.to(16_000);
    near(setup.mono_out(), 0..6_000, 1e-12, |_| 0.0);
    near(setup.mono_out(), 6_000..16_000, 2e-3, |n| rough(n - 6_000));
}

/// Half speed lasts twice as long and keeps the tone's frequency.
#[test]
fn half_speed_doubles_the_length_and_keeps_the_pitch() {
    let value = value(tone, 0.0)
        .with_map(speed(0.5))
        .with_length(BeatDuration::new(3.0));
    let mut setup = clip_test_setup(playing(0, 0.0), value);
    setup.to(73_000);
    let out = setup.mono_out();
    let crossings = |frames: std::ops::Range<usize>| {
        out[frames]
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count()
    };
    // 64 000 frames of output: 1 000 periods of the source's own, not 500.
    assert_eq!(crossings(4_000..68_000), 1_000);
    // It sounds to the clip's end, 72 000 frames, past the source's 40 000.
    assert!(out[71_000..71_900].iter().any(|x| x.abs() > 0.2));
    near(out, 72_064..73_000, 1e-12, |_| 0.0);
}

/// The frame about which the energy of `out` around `frame` lies, and the furthest frame from
/// there with a tenth of its peak.
fn click_at(out: &[f64], frame: usize) -> (f64, f64) {
    let frames = frame - 3_000..frame + 3_000;
    let energy: f64 = frames.clone().map(|n| out[n] * out[n]).sum();
    let centroid = frames
        .clone()
        .map(|n| n as f64 * out[n] * out[n])
        .sum::<f64>()
        / energy;
    let peak = frames.clone().map(|n| out[n].abs()).fold(0.0, f64::max);
    let furthest = frames
        .filter(|&n| out[n].abs() > peak / 10.0)
        .map(|n| (n as f64 - frame as f64).abs())
        .fold(0.0, f64::max);
    (centroid, furthest)
}

/// A click lands within a hop of the frame the map puts it on, once, at any speed; with
/// transients off its copies stay within N / 2s + N / 2 of there.
#[test]
fn a_click_lands_where_the_map_puts_it() {
    let click = |n: usize| f64::from(u8::from(n == 16_000)) * 0.8;
    for rate in [0.5, 1.0, 2.0, 4.0] {
        let at = (16_000.0 / rate) as usize + 4_000;
        for transients in [Transients::Preserve, Transients::Off] {
            let value = value(click, 4_000.0 / BEAT as f64)
                .with_map(speed(rate))
                .with_transients(transients);
            let mut setup = clip_test_setup(playing(0, 0.0), value);
            setup.to(at + 3_000);
            let (centroid, furthest) = click_at(setup.mono_out(), at);
            let (hop, spread) = match transients {
                Transients::Preserve => (256.0, 256.0),
                _ => (256.0, 1_024.0 / (2.0 * rate) + 512.0),
            };
            assert!(
                (centroid - at as f64).abs() <= hop && furthest <= spread,
                "speed {rate}, {transients:?}: about {centroid}, out to {furthest}, for {at}"
            );
        }
    }
}

/// A clip given its value [`lead`](VocoderSettings::lead) frames before it sounds is primed in
/// time at every speed and offset: at speed 1 it is the source. One given it just before is
/// filled at unit step and counted: the source at unit step from its first frame, whatever its
/// speed, and after the unit-step fill at speed 1 the source still.
#[test]
fn a_clip_given_its_lead_primes_in_time_and_one_without_is_filled_at_unit_step() {
    let start = 24_000;
    let lead = settings().lead(Samples::new(64)).get();
    let render = |rate: f64, index: u32, given: usize| {
        let mut setup = clip_test_setup_with_settings(playing(0, 0.0), settings(), index);
        setup.to(given);
        setup
            .handle
            .set(value(rough, 1.0).with_map(speed(rate)))
            .unwrap();
        setup.to(start + 4_000);
        let late = setup.handle.readings.unprepared_starts.get().lost;
        (late, setup.mono_out()[start..].to_vec())
    };
    for rate in [0.25, 1.0, 2.0, 4.0] {
        for index in [0, 1, 3] {
            let (late, timely) = render(rate, index, start - lead);
            assert_eq!(late, 0, "speed {rate}, offset {index}");
            let (late, hurried) = render(rate, index, start - 100);
            assert_eq!(late, 1, "speed {rate}, offset {index}");
            near(&hurried, 0..UNIT_STEP_FILL_FRAMES, 1e-6, rough);
            if rate == 1.0 {
                near(&timely, 0..4_000, 2e-3, rough);
                near(&hurried, 0..4_000, 2e-3, rough);
            }
        }
    }
}

/// Stopped on a beat, a clip is prepared once it has primed, which takes blocks; then playback
/// rolls, and it is on its source from that frame: at the vocoder of the clip, in its middle and at
/// speed 4. How long the locate took changes no bit.
#[test]
fn after_a_locate_the_first_frame_is_already_right() {
    let lead = settings().lead(Samples::new(64)).get();
    for (beat, rate) in [(0.0, 1.0), (0.5, 1.0), (0.25, 4.0)] {
        let render = |stopped_for: usize| {
            let mut setup = clip_test_setup(stopped(beat), value(rough, 0.0).with_map(speed(rate)));
            setup.block(64);
            assert_eq!(setup.handle.prepared(), None, "it has not primed yet");
            setup.to(lead);
            let id = setup.transport.current().locate_id();
            assert_eq!(setup.handle.prepared(), Some(id));
            setup.to(stopped_for);
            let roll = setup.frame();
            setup.roll_at(beat);
            setup.to(roll + 8_000);
            assert_eq!(setup.handle.readings.unprepared_starts.get().lost, 0);
            setup.mono_out()[roll..].to_vec()
        };
        let out = render(lead);
        let from = (beat * BEAT as f64 * rate) as usize;
        if rate == 1.0 {
            // A side that starts in the middle of its sample fades in.
            near(&out, 0..8_000, 2e-3, |n| {
                let gain = if from == 0 {
                    1.0
                } else {
                    (n as f64 / 64.0).min(1.0)
                };
                gain * rough(from + n)
            });
        }
        let long = render(3 * lead);
        assert_eq!(out.iter().zip(&long).position(|(a, b)| a != b), None);
    }
}

/// A clip that starts after the beat the transport stands on is primed for its start while it
/// stands there: one that starts 500 frames on has no time to prime once it rolls.
#[test]
fn a_locate_before_the_clip_primes_for_its_start() {
    let start = 12_500.0 / BEAT as f64;
    let mut setup = clip_test_setup(stopped(0.5), value(rough, start));
    setup.to(settings().lead(Samples::new(64)).get());
    let roll = setup.frame();
    setup.roll_at(0.5);
    setup.to(roll + 6_000);
    assert_eq!(setup.handle.readings.unprepared_starts.get().lost, 0);
    let out = &setup.mono_out()[roll..];
    near(out, 0..500, 1e-12, |_| 0.0);
    near(out, 500..6_000, 2e-3, |n| rough(n - 500));
}

/// Other audio set while the clip sounds is filled at unit step, counted, and joined with no step.
#[test]
fn other_audio_is_filled_at_unit_step_and_joined() {
    let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    setup.to(10_000);
    let late = setup.handle.readings.unprepared_starts.get().lost;
    setup.handle.set(value(|n| tone(n + 16), 0.0)).unwrap();
    setup.to(14_000);
    assert_eq!(setup.handle.readings.unprepared_starts.get().lost, late + 1);
    assert!(largest_step(setup.mono_out()) < STEP);
    near(setup.mono_out(), 10_064..14_000, 2e-3, |n| tone(n + 16));
}

/// Where blocks are cut changes no bit: at a start, a wrap inside the clip and the clip's end.
#[test]
fn block_length_changes_no_bit() {
    let render = |block: usize| {
        let value = value(rough, 0.25)
            .with_map(speed(1.5))
            .with_length(BeatDuration::new(1.0));
        let mut setup = clip_test_setup(looped(playing(0, 0.0), 0.0, 1.0), value);
        while setup.frame() < 50_000 {
            setup.block(block.min(50_000 - setup.frame()));
        }
        setup.mono_out().to_vec()
    };
    let whole = render(512);
    for block in [1, 63, 300] {
        let cut = render(block);
        assert_eq!(
            whole.iter().zip(&cut).position(|(a, b)| a != b),
            None,
            "{block}"
        );
    }
}

/// A wrap of the loop inside a clip is primed for, and nothing is cut: no step is larger than the
/// tone's own. Nor is one at the clip's end, a stop or a new gain.
#[test]
fn no_splice_steps() {
    // The loop wraps a third of the way into a period, so the two sides differ.
    let wraps_at = 10_021.0 / BEAT as f64;
    let value_of = || value(tone, 0.0).with_length(BeatDuration::new(2.0));
    let mut looping = clip_test_setup(looped(playing(0, 0.0), 0.0, wraps_at), value_of());
    looping.to(64);
    // The clip was due at once, with no lead.
    let late = looping.handle.readings.unprepared_starts.get();
    looping.to(25_000);
    assert_eq!(looping.handle.readings.unprepared_starts.get(), late);
    assert!(largest_step(looping.mono_out()) < STEP);

    // One value, so that the new gain is all that changes.
    let first = value_of();
    let mut ending = clip_test_setup(playing(0, 0.0), first.clone());
    // At a crest of the tone.
    ending.to(20_016);
    ending
        .handle
        .set(first.with_gain(tutti_units::Gain::new(0.5)))
        .unwrap();
    ending.to(49_000);
    assert!(largest_step(ending.mono_out()) < STEP);
    near(ending.mono_out(), 48_064..49_000, 1e-12, |_| 0.0);

    let mut stopping = clip_test_setup(playing(0, 0.0), value_of());
    stopping.to(10_016);
    stopping.stop_on(0.5);
    stopping.to(11_000);
    assert!(largest_step(stopping.mono_out()) < STEP);
    near(stopping.mono_out(), 10_080..11_000, 1e-12, |_| 0.0);
}

/// A tempo change from the playhead on, or from a place the vocoder has stated positions past,
/// moves nothing that is read now: a clip that follows the tempo goes on with no jump and no
/// priming.
#[test]
fn a_new_tempo_from_the_playhead_primes_nothing() {
    for from in [10_000usize, 10_200] {
        let beat = from as f64 / BEAT as f64;
        let value = value(tone, 0.0).with_map(beat_map(0.5));
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        setup.to(10_000);
        let late = setup.handle.readings.unprepared_starts.get();
        setup.command(tempo_from(beat, 150.0));
        setup.to(20_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get(),
            late,
            "from {from}"
        );
        assert!(largest_step(setup.mono_out()) < STEP, "from {from}");
    }
}

/// A tempo of 120 BPM up to `beat` and of `bpm` from there, at once.
fn tempo_from(beat: f64, bpm: f64) -> Command {
    tempo_points(&[(0.0, 120.0), (beat, bpm)])
}

/// A tempo that steps to each of `points`, a beat and its beats a minute, at once.
fn tempo_points(points: &[(f64, f64)]) -> Command {
    use tutti_tempo::{TempoMap, TempoPoint, Transition};
    let points = points.iter().map(|&(beat, bpm)| TempoPoint {
        beat: Beat::new(beat),
        tempo: tutti_units::Bpm::new(bpm).unwrap(),
        transition: Transition::Step,
    });
    Command::Tempo {
        map: TempoMap::new(points.collect::<Vec<_>>()).unwrap(),
        at: At::NextBlock,
    }
}

/// A tone of 480 Hz, a period of 100 frames: no vocoder hop or move of the tests below is a whole
/// number of its periods by construction.
fn slow_tone(n: usize) -> f64 {
    0.5 * (n as f64 * std::f64::consts::TAU / 100.0).sin()
}

/// The source frame a sweep is at its middle frequency on, for a clip in seconds at `rate`: where
/// the clips below are after their first 20 000 frames.
fn middle(rate: f64) -> f64 {
    rate * 788_000.0
}

/// A tone whose frequency, in cycles a source frame, rises by 4e-7 a frame through 0.05 at
/// `middle`: its pitch says where in the source it is.
fn sweep(middle: f64, n: usize) -> f64 {
    let at = n as f64 - middle;
    0.5 * (std::f64::consts::TAU * (0.05 * at + 2e-7 * at * at)).sin()
}

/// The source frame heard over the 1024 frames of `out` about `at`, by the middle one of the
/// periods there, so that a splice among them is not heard as a pitch.
#[track_caller]
fn heard(out: &[f64], at: usize, middle: f64) -> f64 {
    let part = &out[at - 512..at + 512];
    let crossings: Vec<f64> = part
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
        .map(|(n, pair)| n as f64 + pair[0] / (pair[0] - pair[1]))
        .collect();
    let mut periods: Vec<f64> = crossings.windows(2).map(|two| two[1] - two[0]).collect();
    periods.sort_by(f64::total_cmp);
    middle + (1.0 / periods[periods.len() / 2] - 0.05) / 4e-7
}

/// A clip of [`sweep`] on beat 0 in seconds at `rate`, playing from beat 32 at 120 BPM, after its
/// first 20 000 frames.
fn swept(rate: f64) -> Stretched {
    let audio = ClipAudio::Float(audio(4_000_000, 1, |n, _| sweep(middle(rate), n) as f32));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    let value = ClipValue::new(audio, layout, Beat::new(0.0)).with_map(speed(rate));
    let mut setup = clip_test_setup(playing(0, 32.0), value);
    setup.to(20_000);
    setup
}

/// Changes the tempo of `setup`, a clip in seconds at `rate`, so that what is read now moves by
/// `moved` source frames, and returns the source frame read now under it.
fn drag(setup: &mut Stretched, rate: f64, bpm: &mut f64, moved: f64) -> f64 {
    let now = Frame::new(setup.frame() as u64);
    let beat = setup.transport.current().position_at(now).beat.get();
    let source = rate * beat * 2_880_000.0 / *bpm + moved;
    *bpm = rate * beat * 2_880_000.0 / source;
    setup.command(tempo(*bpm));
    source
}

/// What is heard of a clip of [`sweep`] under a tempo dragged, new at every block of 64, down for
/// half of 400 blocks and up again: it keeps its level with no step, and every 1024 frames what is
/// heard is within `near` source frames of what is read. Then the drag ends, and two unit-step
/// fills' lengths on it is within 500 frames of the path and nothing unit-step fills any more.
/// Returns the unit-step fills the drag made.
#[track_caller]
fn heard_through_a_drag(rate: f64, moved: f64, near: f64) -> u64 {
    let mut setup = swept(rate);
    let late = setup.handle.readings.unprepared_starts.get().lost;
    let (mut bpm, mut read) = (120.0, Vec::new());
    for block in 0..400 {
        let moved = if block < 200 { moved } else { -moved };
        read.push(drag(&mut setup, rate, &mut bpm, moved));
        setup.block(64);
    }
    let fills = setup.handle.readings.unprepared_starts.get().lost - late;
    // The path at the drag's end, which it goes on from at its speed.
    let end = read[399] + 64.0 * rate * 120.0 / bpm;
    let ended = setup.frame();
    setup.to(ended + 2 * UNIT_STEP_FILL_FRAMES + 1024);
    let at_rest = setup.handle.readings.unprepared_starts.get();
    setup.to(ended + 2 * UNIT_STEP_FILL_FRAMES + 4096);
    assert_eq!(
        setup.handle.readings.unprepared_starts.get(),
        at_rest,
        "{rate} {moved}"
    );
    let out = setup.mono_out();
    assert!(
        largest_step(out) < 0.35,
        "{rate} {moved}: {}",
        largest_step(out)
    );
    for (at, part) in out[20_000..].as_chunks::<256>().0.iter().enumerate() {
        let peak = part.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
        assert!(peak > 0.45, "{rate} {moved}: a peak of {peak} at {at}");
    }
    for block in (8..392).step_by(16) {
        let at = 20_000 + 64 * block;
        let off = heard(out, at, middle(rate)) - read[block];
        assert!(off.abs() < near, "{rate} {moved}: {off} off at {at}");
    }
    let since = 2 * UNIT_STEP_FILL_FRAMES + 2048;
    let off = heard(out, ended + since, middle(rate)) - (end + since as f64 * rate * 120.0 / bpm);
    assert!(
        off.abs() < 500.0,
        "{rate} {moved}: {off} off after the drag"
    );
    fills
}

/// From frame `from` on, `out` is a tone of [`slow_tone`]'s pitch and level with no step.
#[track_caller]
fn keeps_the_tone(out: &[f64], from: usize) {
    let out = &out[from..];
    assert!(largest_step(out) < 0.04, "{}", largest_step(out));
    let periods = out
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    assert!(periods.abs_diff(out.len() / 100) <= 1, "{periods} periods");
    for (at, part) in out.as_chunks::<128>().0.iter().enumerate() {
        let peak = part.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
        assert!(peak > 0.45, "a peak of {peak} at {}", from + 128 * at);
    }
}

/// A clip of [`slow_tone`] on beat 0 under `map`, playing from beat 32 at 120 BPM, after its
/// first 20 000 frames.
fn dragged(map: impl Into<ClipMap>) -> Stretched {
    let audio = ClipAudio::Float(audio(2_000_000, 1, |n, _| slow_tone(n) as f32));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    let value = ClipValue::new(audio, layout, Beat::new(0.0)).with_map(map);
    let mut setup = clip_test_setup(playing(0, 32.0), value);
    setup.to(20_000);
    setup
}

/// A tempo dragged, new at every block, whose moves leave the path's advance over a hop between
/// none and a window: the vocoder follows it, forward and back, slow and fast, with nothing
/// filled at unit step, and what is heard is where the path is.
#[test]
fn a_tempo_drag_is_followed_without_a_unit_step_fill() {
    // The speed of the clip, and the source frames a block's change moves what is read by.
    for (rate, moved) in [(0.5, 16.0), (0.5, 30.0), (2.0, 16.0), (2.0, 100.0)] {
        let fills = heard_through_a_drag(rate, moved, 1500.0);
        assert_eq!(fills, 0, "{rate} {moved}");
    }
}

/// A tempo dragged past what a vocoder follows, a path that runs backwards among them, is filled at
/// unit step: the source is heard at its own pitch and level, no further from the path than a
/// fill's length covers at its speed, and it is stretched again within two fills' lengths of the
/// drag's end.
#[test]
fn a_drag_past_what_a_vocoder_follows_is_heard_as_the_source_on_its_path() {
    for (rate, moved) in [(0.5, 200.0), (1.0, 300.0), (2.0, 300.0), (4.0, 100.0)] {
        let ceiling = UNIT_STEP_FILL_FRAMES as f64 * f64::max(rate, 1.0);
        let fills = heard_through_a_drag(rate, moved, ceiling + 1500.0);
        assert!(fills > 0, "{rate} {moved}");
    }
}

/// At speeds where a hop of the path is nearly a window, any drag forward takes the vocoder
/// past one, and is filled at unit step: tones that no hop is a whole number of periods of keep
/// their level and their periods.
#[test]
fn a_drag_of_a_fast_clip_keeps_level_and_pitch() {
    for period in [100.0, 77.0] {
        for (rate, moved) in [(3.0, 100.0), (4.0, 16.0), (4.0, 100.0)] {
            let tone = move |n: usize| 0.5 * (n as f64 * std::f64::consts::TAU / period).sin();
            let audio = ClipAudio::Float(audio(4_000_000, 1, |n, _| tone(n) as f32));
            let layout = SampleLayout::new(audio.frames()).unwrap();
            let value = ClipValue::new(audio, layout, Beat::new(0.0));
            let mut setup = clip_test_setup(playing(0, 32.0), value.with_map(speed(rate)));
            setup.to(20_000);
            let mut bpm = 120.0;
            for _ in 0..300 {
                drag(&mut setup, rate, &mut bpm, moved);
                setup.block(64);
            }
            let out = &setup.mono_out()[20_000..];
            let periods = out
                .windows(2)
                .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
                .count();
            let expected = out.len() as f64 / period;
            assert!(
                (periods as f64 / expected - 1.0).abs() < 0.06,
                "{period} {rate} {moved}: {periods} periods for {expected}"
            );
            for (at, part) in out.as_chunks::<128>().0.iter().enumerate() {
                let peak = part.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
                assert!(peak > 0.45, "{period} {rate} {moved}: {peak} at {at}");
            }
        }
    }
}

/// A tempo dragged that moves nothing read now is never filled at unit step: a clip in beats under
/// any tempo, and a clip in seconds under a drag of a tempo point ahead of the playhead or of
/// points put at it.
#[test]
fn a_tempo_drag_that_moves_nothing_read_fills_nothing() {
    // 120 up to 140 beats a minute and back, a block at a time.
    let bpm = |block: usize| 140.0 - (block as f64 - 200.0).abs() / 10.0;
    for slope in [0.25, 1.0] {
        let mut setup = dragged(beat_map(slope));
        let late = setup.handle.readings.unprepared_starts.get();
        for block in 0..400 {
            setup.command(tempo(bpm(block)));
            setup.block(64);
        }
        assert_eq!(
            setup.handle.readings.unprepared_starts.get(),
            late,
            "beats at {slope}"
        );
        keeps_the_tone(setup.mono_out(), 20_000);
    }
    for at_the_playhead in [false, true] {
        let mut setup = dragged(speed(0.5));
        let late = setup.handle.readings.unprepared_starts.get();
        let mut points = vec![(0.0, 120.0)];
        for block in 0..400 {
            if at_the_playhead {
                let now = Frame::new(setup.frame() as u64);
                let beat = setup.transport.current().position_at(now).beat.get();
                points.push((beat, bpm(block)));
                setup.command(tempo_points(&points));
            } else {
                setup.command(tempo_points(&[(0.0, 120.0), (100.0, bpm(block))]));
            }
            setup.block(64);
        }
        assert_eq!(
            setup.handle.readings.unprepared_starts.get(),
            late,
            "{at_the_playhead}"
        );
        keeps_the_tone(setup.mono_out(), 20_000);
    }
}

/// A quiet tone with an attack of 32 frames at each of `attacks`.
fn struck(attacks: &[usize], n: usize) -> f64 {
    if attacks.iter().any(|&at| (at..at + 32).contains(&n)) {
        if n % 8 < 4 { 0.9 } else { -0.9 }
    } else {
        slow_tone(n) / 5.0
    }
}

/// A tempo's beats a minute at `block` of a drag that goes to and fro: under a clip in seconds at
/// speed 2 and beat 32, each change moves what is read by 1 024 source frames, which no vocoder
/// follows.
fn to_and_fro(block: usize) -> f64 {
    if block.is_multiple_of(2) {
        120.0
    } else {
        120.08
    }
}

/// A clip of [`struck`] at speed 2 in seconds, playing from beat 32, after 20 000 frames and 9
/// blocks of [`to_and_fro`], so that it is filled at unit step.
fn struck_in_a_drag(attacks: Vec<usize>) -> (Stretched, ClipAudio<f32>) {
    let audio = ClipAudio::Float(audio(4_000_000, 1, |n, _| struck(&attacks, n) as f32));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    let value = ClipValue::new(audio.clone(), layout, Beat::new(0.0)).with_map(speed(2.0));
    let mut setup = clip_test_setup(playing(0, 32.0), value);
    setup.to(20_000);
    let late = setup.handle.readings.unprepared_starts.get().lost;
    for block in 0..9 {
        setup.command(tempo(to_and_fro(block)));
        setup.block(64);
    }
    assert!(
        setup.handle.readings.unprepared_starts.get().lost > late,
        "filled at unit step by the drag"
    );
    (setup, audio)
}

/// The attack at source frame `target` is read whole from output frame `on`: the source was read
/// from its place on the path there, at unit step.
#[track_caller]
fn whole(setup: &Stretched, attacks: &[usize], on: usize, target: usize) {
    near(setup.mono_out(), on - 4..on + 36, 1e-6, |n| {
        struck(attacks, target + n - on)
    });
}

/// A seek inside a drag, and a second one a block later, each have the source read from their own
/// target at once, the drag going on: the attack 100 frames past it is whole and on its frame.
#[test]
fn a_seek_inside_a_drag_is_read_from_its_target_at_once() {
    let attacks = vec![400_000, 900_000];
    let (mut setup, _) = struck_in_a_drag(attacks.clone());
    let mut on = Vec::new();
    for (block, &target) in attacks.iter().enumerate() {
        let bpm = to_and_fro(block);
        setup.command(tempo(bpm));
        on.push(setup.frame() + 100);
        // Half a source frame on, so that the frame read is not a rounding's.
        setup.seek((target as f64 - 99.5) * bpm / (2.0 * 2_880_000.0));
        setup.block(64);
    }
    // The first target's attack is past the second seek: only the second is heard to its end.
    for block in 0..4 {
        setup.command(tempo(to_and_fro(block)));
        setup.block(64);
    }
    whole(&setup, &attacks, on[1], attacks[1]);

    let (mut setup, _) = struck_in_a_drag(attacks.clone());
    setup.command(tempo(120.0));
    let on = setup.frame() + 100;
    setup.seek((attacks[0] as f64 - 99.5) * 120.0 / (2.0 * 2_880_000.0));
    setup.block(64);
    for block in 1..4 {
        setup.command(tempo(to_and_fro(block)));
        setup.block(64);
    }
    whole(&setup, &attacks, on, attacks[0]);
}

/// A seek queued inside a drag, further ahead than a priming takes, is read from its target on its
/// frame.
#[test]
fn a_queued_seek_inside_a_drag_is_read_from_its_target() {
    let attacks = vec![400_000];
    let (mut setup, _) = struck_in_a_drag(attacks.clone());
    let at = setup.frame() + 128 * 64;
    setup.command(tempo(120.0));
    setup.command(Command::Seek {
        to: Beat::new((attacks[0] as f64 - 99.5) / 48_000.0),
        at: At::Frame(Frame::new(at as u64)),
    });
    for block in 0..126 {
        setup.command(tempo(to_and_fro(block)));
        setup.block(64);
    }
    // The drag rests on the tempo the target was placed at for the last blocks before it.
    setup.command(tempo(120.0));
    setup.to(at + 2_048);
    whole(&setup, &attacks, at + 100, attacks[0]);
}

/// A loop's wraps inside a drag, of a loop whose length is less than a drag may lag, have the
/// source read from the loop's start on the wrap's frame.
#[test]
fn a_wrap_inside_a_drag_is_read_from_the_loops_start_at_once() {
    // 600 output frames, 1 200 source frames, ahead of the playhead.
    let (from, to) = (33.0, 33.025);
    let target = (from * 48_000.0) as usize + 100;
    let attacks = vec![target];
    let (mut setup, _) = struck_in_a_drag(attacks.clone());
    setup.command(loop_of(Some((from, to))));
    let mut wraps = Vec::new();
    for block in 0..500 {
        let start = setup.frame();
        let beat = setup
            .transport
            .current()
            .position_at(Frame::new(start as u64))
            .beat
            .get();
        // The tempo the loop's start is read at is one the attack was placed for.
        let nears = beat + 128.0 / BEAT as f64 >= to;
        setup.command(tempo(if nears { 120.0 } else { to_and_fro(block) }));
        let now = |n: usize| {
            setup
                .transport
                .current()
                .position_at(Frame::new(n as u64))
                .beat
                .get()
        };
        wraps.extend((start + 1..start + 64).filter(|&n| now(n) < now(n - 1)));
        setup.block(64);
    }
    assert!(wraps.len() > 4, "{wraps:?}");
    for on in wraps {
        whole(&setup, &attacks, on + 100, target);
    }
}

/// A clip moved inside a drag, by less than a drag may lag, is read from where it now lies at
/// once, whenever in the drag it is moved.
#[test]
fn a_clip_moved_inside_a_drag_is_read_from_its_new_place_at_once() {
    // The move, 300 source frames on.
    let start = -300.0 / 48_000.0;
    for phase in 0..12 {
        // Where in the source the clip so moved reads 100 frames after the move.
        let drag = |setup: &mut Stretched| {
            for block in 9..9 + 2 * phase {
                setup.command(tempo(to_and_fro(block)));
                setup.block(64);
            }
            setup.command(tempo(120.0));
        };
        let (mut probe, _) = struck_in_a_drag(Vec::new());
        drag(&mut probe);
        let now = Frame::new(probe.frame() as u64);
        let beat = probe.transport.current().position_at(now).beat.get();
        let attacks = vec![((beat - start) * 2.0 * 24_000.0) as usize + 100];

        let (mut setup, audio) = struck_in_a_drag(attacks.clone());
        drag(&mut setup);
        let on = setup.frame() + 100;
        let layout = SampleLayout::new(audio.frames()).unwrap();
        let moved = ClipValue::new(audio, layout, Beat::new(start)).with_map(speed(2.0));
        setup.handle.set(moved).unwrap();
        setup.block(64);
        for block in 1..4 {
            setup.command(tempo(to_and_fro(block)));
            setup.block(64);
        }
        // To within a source frame: the place in the source is a rounding's to that.
        let out = setup.mono_out();
        let read = (attacks[0] - 1..=attacks[0] + 1).any(|target| {
            (on - 4..on + 36).all(|n| (out[n] - struck(&attacks, target + n - on)).abs() < 1e-6)
        });
        assert!(read, "phase {phase}: {:?}", &out[on - 4..on + 4]);
    }
}

/// A speed under a quarter or over four is refused, as is a hop over a quarter of its window.
#[test]
fn what_the_vocoder_cannot_follow_is_refused() {
    let setup = clip_test_setup_with_settings(stopped(0.0), settings(), 0);
    // A source is at the session's rate, so that a unit step is its own pitch.
    let other = ClipAudio::Float(Arc::new(tutti_buffers::AudioBuf::from_mono(
        SampleRate::HZ_44100,
        &[0.0; 100],
    )));
    let layout = SampleLayout::new(other.frames()).unwrap();
    assert!(matches!(
        setup
            .handle
            .set(ClipValue::new(other, layout, Beat::new(0.0))),
        Err(ClipError::Rate { .. })
    ));
    for (rate, refused) in [(0.2, true), (0.25, false), (4.0, false), (4.5, true)] {
        let set = setup.handle.set(value(tone, 0.0).with_map(speed(rate)));
        assert_eq!(
            matches!(set, Err(ClipError::Speed { segment: 0, .. })),
            refused,
            "{rate}"
        );
    }
    // A rectangular window overlap-adds at any hop that divides it.
    let geometry = |window: usize, hop: usize| {
        let shape = StftGeometry::new(
            SampleRate::HZ_48000,
            WindowLength::new(Samples::new(window)).unwrap(),
            HopSize::new(Samples::new(hop)).unwrap(),
        )
        .with_window(CosineWindow::RECTANGULAR);
        settings().with_geometry(ColaGeometry::try_from(shape).unwrap())
    };
    assert!(geometry(1_024, 256).is_ok());
    assert!(matches!(geometry(1_024, 512), Err(ClipError::Hop { .. })));
}

/// The audio is stored once whatever the settings: a value set again with the same audio and
/// another gain primes nothing.
#[test]
fn a_new_gain_primes_nothing() {
    let audio = ClipAudio::Float(Arc::clone(&ramps(FRAMES, 1)));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    let value = ClipValue::new(audio, layout, Beat::new(0.0));
    let mut setup = clip_test_setup(playing(0, 0.0), value.clone());
    setup.to(8_000);
    let late = setup.handle.readings.unprepared_starts.get();
    setup
        .handle
        .set(value.with_gain(tutti_units::Gain::new(0.5)))
        .unwrap();
    setup.to(16_000);
    assert_eq!(setup.handle.readings.unprepared_starts.get(), late);
}

/// Before its start and past its end a clip's frames are made of the source its path would have
/// reached there, at the path's speed: an attack is where that puts it. At speed 2 and from a
/// source offset, one 200 source frames in lands 100 frames after the start, alone, and one 60
/// past where the clip ends lands 30 frames into the fade that runs on.
#[test]
fn off_its_window_the_path_keeps_its_speed() {
    let (start, length, offset) = (BEAT, BEAT / 2, 8_000);
    let path: TimeMap<Seconds> = TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(offset as f64 / 48_000.0),
        slope: SecondsPerSecond::new(2.0).unwrap(),
    }])
    .unwrap();
    let render = |click: usize| {
        let at = move |n: usize| f64::from(u8::from(n == click)) * 0.8;
        let value = value(at, 1.0)
            .with_map(path.clone())
            .with_length(BeatDuration::new(0.5));
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        setup.to(start + length + 1_000);
        setup.mono_out().to_vec()
    };
    // Alone: no frame made before the start put a copy of it anywhere else.
    let early = render(offset + 2 * 100);
    near(&early, start..start + length, 0.02, |n| {
        0.8 * f64::from(u8::from(n == start + 100))
    });
    let end = start + length;
    let late = render(offset + 2 * (length + 30));
    near(&late, end - 500..end + 64, 0.02, |n| {
        tail(
            0.8 * f64::from(u8::from(n == end + 30)),
            n.saturating_sub(end),
        )
    });
}

/// A locate while the clip sounds leaves the frames the vocoder was making: what was composed of
/// them is joined to the new ones with no step.
#[test]
fn a_locate_while_rolling_is_joined() {
    let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    setup.to(10_016);
    let late = setup.handle.readings.unprepared_starts.get().lost;
    // A quarter of a period on in the source from where it was.
    setup.roll_at(10_032.0 / BEAT as f64);
    setup.to(14_000);
    assert!(largest_step(setup.mono_out()) < STEP);
    near(setup.mono_out(), 11_200..14_000, 2e-3, |n| tone(n + 16));
    assert_eq!(setup.handle.readings.unprepared_starts.get().lost, late + 1);
}

/// A change of the graph's latency moves the output frames on or back under a playing clip: it is
/// joined with no step, within what the vocoder has made or past it.
#[test]
fn a_skip_of_the_output_frames_is_joined() {
    // Each is filled at unit step, within what the vocoder has made or past it.
    for skipped in [16, 4_112, -16, -4_080] {
        let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
        setup.to(10_016);
        let late = setup.handle.readings.unprepared_starts.get().lost;
        setup.skip(skipped);
        setup.to(14_000);
        assert!(largest_step(setup.mono_out()) < STEP, "{skipped}");
        near(setup.mono_out(), 11_200..14_000, 2e-3, |n| {
            tone((n as i64 + skipped) as usize)
        });
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost - late,
            1,
            "{skipped}"
        );
    }
}

/// A locate to where the playhead already is moves no position, but what follows is another
/// vocoder's: its phases are not those of the frames composed, so the two are joined.
#[test]
fn a_locate_in_place_is_joined() {
    let value = value(tone, 0.0).with_map(speed(1.5));
    let mut setup = clip_test_setup(playing(0, 0.0), value);
    setup.to(10_016);
    setup.roll_at(10_016.0 / BEAT as f64);
    setup.to(14_000);
    assert!(largest_step(setup.mono_out()) < STEP);
}

/// An attack just after a seek's target is where the map puts the target, whole, at any speed,
/// whether the clip sounded before the seek or not: the source is read at unit step until the
/// vocoder takes over. Only the clip's own splice fades the first 64 frames.
#[test]
fn a_seek_keeps_the_attack_at_its_target() {
    let at = 10_000;
    // Beat 1 of a clip from beat 1: source frame 0 is its first; and beat 2, in its middle.
    for (before, clip_start) in [(2.0, 1.0), (0.0, 1.0)] {
        for rate in [0.5, 1.0, 2.0, 4.0] {
            let target = 4_000;
            let value = value(rough, clip_start).with_map(speed(rate));
            let mut setup = clip_test_setup(playing(0, before), value);
            setup.to(at);
            // The beat whose source frame is `target`.
            let beat = clip_start + target as f64 / rate / BEAT as f64;
            setup.roll_at(beat);
            setup.to(at + 2_000);
            near(
                setup.mono_out(),
                at + 64..at + UNIT_STEP_FILL_FRAMES,
                1e-6,
                |n| rough(target + n - at),
            );
            // Then the vocoder has taken over: at another speed it is the source no longer.
            if rate != 1.0 {
                let after = &setup.mono_out()
                    [at + UNIT_STEP_FILL_FRAMES + 64..at + UNIT_STEP_FILL_FRAMES + 320];
                let step = after.iter().enumerate();
                let off =
                    step.map(|(k, x)| (x - rough(target + UNIT_STEP_FILL_FRAMES + 64 + k)).abs());
                assert!(off.fold(0.0, f64::max) > 0.05, "speed {rate}");
            }
        }
    }
}

/// A clip that starts just after a seek's target starts on its own first frame, with its own first
/// sample, as far into the unit-step fill as it lies.
#[test]
fn a_clip_that_starts_after_a_seek_starts_on_its_first_sample() {
    let at = 10_000;
    for rate in [0.5, 2.0] {
        let value = value(rough, 2.0).with_map(speed(rate));
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        setup.to(at);
        // 200 frames before the clip's start.
        setup.roll_at(2.0 - 200.0 / BEAT as f64);
        setup.to(at + 2_000);
        near(setup.mono_out(), at..at + 200, 1e-12, |_| 0.0);
        near(
            setup.mono_out(),
            at + 200..at + 200 + UNIT_STEP_FILL_FRAMES,
            1e-6,
            |n| rough(n - at - 200),
        );
    }
}

/// Where the vocoder takes over, at a speed other than 1, two places of the source are joined by
/// the clip's own law, linear with gains summing to 1: the level does not rise over the sides'.
#[test]
fn a_unit_step_fill_is_joined_without_a_rise() {
    for offset in 0..8 {
        let mut setup = clip_test_setup_with_settings(playing(0, 0.0), settings(), offset);
        setup
            .handle
            .set(value(tone, 0.0).with_map(speed(2.0)))
            .unwrap();
        setup.to(10_000);
        setup.roll_at(0.5 + f64::from(offset) / 3_000.0);
        setup.to(13_000);
        let joined =
            &setup.mono_out()[10_000 + UNIT_STEP_FILL_FRAMES..10_000 + UNIT_STEP_FILL_FRAMES + 64];
        assert!(joined.iter().all(|x| x.abs() < 0.5 * 1.02), "{offset}");
        assert!(largest_step(setup.mono_out()) < STEP, "{offset}");
    }
}

/// A loop that wraps while a unit-step fill lasts takes the source back with it, and the wrap is
/// spliced as a plain clip's is.
#[test]
fn a_wrap_under_a_unit_step_fill_is_followed_and_spliced() {
    // Half a period past a whole number of them, so that the wrap turns the tone over.
    let round = 20_000;
    let region = round as f64 / BEAT as f64;
    let value = value(tone, 0.0);
    let mut setup = clip_test_setup(looped(playing(0, 0.0), 0.0, region), value);
    setup.to(10_000);
    // 300 frames before the wrap.
    let target = round - 300;
    setup.command(loop_of(Some((0.0, region))));
    setup.roll_at(target as f64 / BEAT as f64);
    setup.to(10_000 + UNIT_STEP_FILL_FRAMES);
    assert!(largest_step(setup.mono_out()) < STEP);
    near(
        setup.mono_out(),
        10_364..10_000 + UNIT_STEP_FILL_FRAMES,
        1e-6,
        |n| tone(n - 10_300),
    );
}

/// Once the vocoder has taken over from a unit-step fill it looks for transients again: a click
/// later in the source comes through whole, not spread over a window.
#[test]
fn after_a_unit_step_fill_transients_are_looked_for_again() {
    let (at, click, rate) = (10_000, 20_000, 0.5);
    let value = value(|n| if n == click { 1.0 } else { 0.0 }, 0.0).with_map(speed(rate));
    let mut setup = clip_test_setup(playing(0, 0.0), value);
    setup.to(at);
    // 4 000 source frames short of the click.
    setup.roll_at((click - 4_000) as f64 / rate / BEAT as f64);
    let there = at + (4_000.0 / rate) as usize;
    setup.to(there + 2_000);
    let out = &setup.mono_out()[there - 1_000..there + 1_000];
    let peak = out.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
    assert!(peak > 0.9, "{peak}");
}

/// Seeks a few milliseconds apart, as of a dragged playhead: each starts a unit-step fill anew, and
/// after its splice the source is read from its own target.
#[test]
fn seeks_inside_a_unit_step_fill_each_start_another_from_their_own_target() {
    for rate in [0.5, 2.0] {
        let value = value(rough, 0.0).with_map(speed(rate));
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        setup.to(10_000);
        for (target, lasts) in [(9_000, 100), (2_000, 300), (7_000, 64), (4_000, 500)] {
            let at = setup.frame();
            setup.roll_at(target as f64 / rate / BEAT as f64);
            setup.to(at + lasts);
            near(
                setup.mono_out(),
                (at + 64).min(at + lasts)..at + lasts,
                1e-6,
                |n| rough(target + n - at),
            );
        }
    }
}

/// A loop shorter than a unit-step fill wraps under it without starting another: the count is of
/// unit-step fills, one for one seek.
#[test]
fn a_loop_shorter_than_a_unit_step_fill_is_one_fill() {
    let region = 600.0 / BEAT as f64;
    for rate in [0.5, 1.0, 2.0, 4.0] {
        let value = value(tone, 0.0).with_map(speed(rate));
        let mut setup = clip_test_setup(looped(playing(0, 0.0), 0.0, region), value);
        setup.to(5_000);
        let before = setup.handle.readings.unprepared_starts.get().lost;
        setup.command(loop_of(Some((0.0, region))));
        setup.roll_at(100.0 / BEAT as f64);
        setup.to(10_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost - before,
            1,
            "speed {rate}"
        );
    }
}

/// A seek of a rolling transport, which keeps its roll frame, that is not known long enough
/// ahead to be primed for is filled at unit step, whether it takes effect at once or was queued:
/// the source is read from the target, its attacks whole. So is a seek to the place the transport
/// is on.
#[test]
fn a_seek_known_late_is_filled_at_unit_step() {
    let at = 10_048;
    for rate in [0.5, 2.0] {
        for (notice, target) in [(0, 4_000), (512, 4_000), (0, (at as f64 * rate) as usize)] {
            let value = value(rough, 0.0).with_map(speed(rate));
            let mut setup = clip_test_setup(playing(0, 0.0), value);
            let beat = target as f64 / rate / BEAT as f64;
            // The start, which came unprimed, is a unit-step fill of its own.
            setup.to(at - notice);
            let before = setup.handle.readings.unprepared_starts.get().lost;
            seek_at(&mut setup, beat, at);
            setup.to(at + 2_000);
            let fills = setup.handle.readings.unprepared_starts.get().lost - before;
            assert_eq!(fills, 1, "{rate} {notice} {target}");
            near(
                setup.mono_out(),
                at + 64..at + UNIT_STEP_FILL_FRAMES,
                1e-6,
                |n| rough(target + n - at),
            );
        }
    }
}

/// Queues a seek to `beat` on frame `at`, or seeks at once on that frame.
fn seek_at(setup: &mut Stretched, beat: f64, at: usize) {
    if setup.frame() < at {
        setup.command(Command::Seek {
            to: Beat::new(beat),
            at: At::Frame(Frame::new(at as u64)),
        });
    } else {
        setup.seek(beat);
    }
}

/// Whether a click lands within a hop of `frame` with its attack kept.
fn is_kept(out: &[f64], frame: usize) -> bool {
    let (centroid, furthest) = click_at(out, frame);
    let peak = out[frame - 256..frame + 256]
        .iter()
        .fold(0.0, |peak: f64, x| peak.max(x.abs()));
    (centroid - frame as f64).abs() <= 256.0 && furthest <= 256.0 && peak > 0.4
}

/// A click 200 source frames past a place the position jumps to lands within a hop of the frame
/// the map puts it on: its attack is kept.
fn lands(out: &[f64], frame: usize, context: &str) {
    let (centroid, furthest) = click_at(out, frame);
    assert!(
        is_kept(out, frame),
        "{context}: about {centroid}, out to {furthest}, for {frame}"
    );
}

/// A seek queued the clip's lead ahead is primed for while the old place sounds: no unit-step fill,
/// and the attacks at the target are where the map puts them.
#[test]
fn a_queued_seek_is_primed_for() {
    let at = 20_010;
    let target = 30_000;
    let click = |n: usize| f64::from(u8::from(n == 30_200)) * 0.8;
    for rate in [0.5, 1.0, 2.0, 4.0] {
        let value = value(click, 0.0).with_map(speed(rate));
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        setup.to(5_000);
        let before = setup.handle.readings.unprepared_starts.get().lost;
        seek_at(&mut setup, target as f64 / rate / BEAT as f64, at);
        setup.to(at + 5_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost,
            before,
            "speed {rate}"
        );
        lands(
            setup.mono_out(),
            at + (200.0 / rate) as usize,
            &format!("speed {rate}"),
        );
    }
}

/// The wraps of a loop inside a clip are primed for: no unit-step fill at any of them, and the
/// attacks after each are kept.
#[test]
fn a_wrap_is_primed_for() {
    // The loop starts a quarter of a beat in and is half a beat long.
    let (from, to) = (BEAT / 4, BEAT * 3 / 4);
    for rate in [0.5, 1.0, 2.0] {
        let start = (from as f64 * rate) as usize;
        let click = move |n: usize| f64::from(u8::from(n == start + 200)) * 0.8;
        let value = value(click, 0.0).with_map(speed(rate));
        let region = (0.25, 0.75);
        let mut setup = clip_test_setup(looped(playing(0, 0.0), region.0, region.1), value);
        setup.to(5_000);
        let before = setup.handle.readings.unprepared_starts.get().lost;
        setup.to(to + 3 * (to - from) + 5_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost,
            before,
            "speed {rate}"
        );
        for wrap in 0..3 {
            let frame = to + wrap * (to - from) + (200.0 / rate) as usize;
            lands(
                setup.mono_out(),
                frame,
                &format!("speed {rate}, wrap {wrap}"),
            );
        }
    }
}

/// What a clip was primed for does not come: a queued seek that another overtakes, that a new
/// tempo moves, that the transport stops before, or a loop that is off before it wraps. The clip
/// is where the transport then is, filled at unit step where that is a jump it had not the time to
/// prime for.
#[test]
fn a_prepared_jump_that_does_not_come_is_given_up() {
    let at = 20_010;
    let rate = 1.0;
    let beat = |target: usize| target as f64 / BEAT as f64;
    let start = || {
        let value = value(rough, 0.0).with_map(speed(rate));
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        setup.to(5_000);
        seek_at(&mut setup, beat(30_000), at);
        setup.to(at - 2_000);
        setup
    };

    // Overtaken by a seek at once, elsewhere; the queued one still comes, and is primed again.
    let mut moved = start();
    let before = moved.handle.readings.unprepared_starts.get().lost;
    moved.seek(beat(4_000));
    moved.to(at - 1_000);
    assert_eq!(
        moved.handle.readings.unprepared_starts.get().lost,
        before + 1
    );
    near(moved.mono_out(), at - 1_936..at - 1_300, 1e-6, |n| {
        rough(4_000 + n - (at - 2_000))
    });

    // Another seek queued in its place, on an earlier frame and too late to prime for.
    let mut moved = start();
    let before = moved.handle.readings.unprepared_starts.get().lost;
    seek_at(&mut moved, beat(8_000), at - 1_500);
    moved.to(at - 1_000);
    assert_eq!(
        moved.handle.readings.unprepared_starts.get().lost,
        before + 1
    );
    near(moved.mono_out(), at - 1_436..at - 1_000, 1e-6, |n| {
        rough(8_000 + n - (at - 1_500))
    });

    // Another in its place on an earlier frame, with time to prime for that one instead.
    let other = value(rough, 0.0).with_map(speed(rate));
    let mut moved = clip_test_setup(playing(0, 0.0), other);
    moved.to(5_000);
    seek_at(&mut moved, beat(30_000), at);
    moved.to(at - 4_400);
    let before = moved.handle.readings.unprepared_starts.get().lost;
    seek_at(&mut moved, beat(8_000), at - 200);
    moved.to(at - 100);
    assert_eq!(moved.handle.readings.unprepared_starts.get().lost, before);

    // Overtaken on its own frame by a seek elsewhere.
    let mut moved = start();
    let before = moved.handle.readings.unprepared_starts.get().lost;
    moved.to(at);
    moved.seek(beat(4_000));
    moved.to(at + 1_000);
    assert_eq!(
        moved.handle.readings.unprepared_starts.get().lost,
        before + 1
    );
    near(moved.mono_out(), at + 64..at + 700, 1e-6, |n| {
        rough(4_000 + n - at)
    });

    // Stopped before it lands: nothing sounds from the stop on.
    let mut moved = start();
    moved.command(Command::Stop {
        mode: StopMode::Stop,
        at: At::NextBlock,
    });
    moved.to(at + 2_000);
    near(moved.mono_out(), at - 1_936..at + 2_000, 1e-12, |_| 0.0);

    // A loop that is off before it wraps, long before and once the wrap has been composed: the
    // clip goes on as one with no loop does.
    let render = |off: Option<usize>| {
        let value = value(tone, 0.0);
        let mut setup = clip_test_setup(playing(0, 0.0), value);
        if off.is_some() {
            setup.command(loop_of(Some((0.0, beat(at)))));
        }
        setup.to(off.unwrap_or(at));
        if off.is_some() {
            setup.command(loop_of(None));
        }
        setup.to(at + 4_000);
        (
            setup.handle.readings.unprepared_starts.get().lost,
            setup.mono_out().to_vec(),
        )
    };
    let (plain, without) = render(None);
    // The second is 32 frames short of the wrap, which the frames composed ahead are past.
    for off in [at - 2_000, at - 32] {
        let (fills, out) = render(Some(off));
        // What was composed before the loop was off is faded from.
        near(&out, 0..off, 2e-3, |n| without[n]);
        near(&out, off + 64..at + 4_000, 2e-3, |n| without[n]);
        assert!(largest_step(&out) < STEP);
        if off == at - 2_000 {
            assert_eq!(fills, plain);
        }
    }
}

/// A queued seek that a new tempo moves to another frame, long enough before it lands, is primed
/// for anew: no unit-step fill, and the attack at the target is where it now lands.
#[test]
fn a_queued_seek_that_a_tempo_moves_is_primed_for_anew() {
    let click = |n: usize| f64::from(u8::from(n == 36_200)) * 0.8;
    let mut setup = clip_test_setup(playing(0, 0.0), value(click, 0.0));
    setup.to(4_992);
    setup.command(Command::Seek {
        to: Beat::new(30_000.0 / BEAT as f64),
        at: At::Beat(Beat::new(1.0)),
    });
    setup.to(9_984);
    // The beat of the seek comes later at 100 BPM. The clip is in seconds, so the new tempo moves
    // what is read now as well, which is filled at unit step.
    setup.command(tempo(100.0));
    setup.to(10_048);
    let before = setup.handle.readings.unprepared_starts.get().lost;
    let due = setup.machine.deadline().expect("the seek is queued").get() as usize;
    assert!(due > BEAT + 1_000, "{due}");
    setup.to(due + 4_000);
    assert_eq!(setup.handle.readings.unprepared_starts.get().lost, before);
    // The beat of the seek is the source frame 36 000 at 100 BPM.
    let target = setup
        .transport
        .current()
        .position_at(Frame::new(due as u64))
        .beat;
    let into = (target.get() * 28_800.0).round() as usize;
    lands(setup.mono_out(), due + 36_200 - into, "a moved seek");
}

/// A tempo that moves a clip under its playhead right after a fill's vocoder took over, or
/// before it has, is joined with no step, and after it has is filled at unit step.
#[test]
fn a_move_as_a_unit_step_fill_ends_is_joined() {
    // The unit-step fill of the seek joins on 9 984 + UNIT_STEP_FILL_FRAMES.
    for past in [-64, 0, 32, 64, 96, 128, 160, 192, 224] {
        let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
        setup.to(9_984);
        setup.seek(16_000.0 / BEAT as f64);
        setup.to((9_984 + UNIT_STEP_FILL_FRAMES).saturating_add_signed(past));
        setup.command(tempo(101.0));
        setup.to(14_000);
        assert!(largest_step(setup.mono_out()) < STEP, "{past}");
        // The move of a vocoder that has taken over is filled at unit step, after the start and the
        // seek.
        if past >= 64 {
            assert_eq!(
                setup.handle.readings.unprepared_starts.get().lost,
                3,
                "{past}"
            );
        }
    }
}

/// A jump of the clip's time map is primed for as a wrap is.
#[test]
fn a_jump_of_the_map_is_primed_for() {
    let jumps = 20_000;
    let segment = |start: usize, source: usize| Segment {
        start: Seconds::new(start as f64 / 48_000.0),
        source: Seconds::new(source as f64 / 48_000.0),
        slope: SecondsPerSecond::new(1.0).unwrap(),
    };
    let map: TimeMap<Seconds> = TimeMap::new([segment(0, 0), segment(jumps, 30_000)]).unwrap();
    let click = |n: usize| f64::from(u8::from(n == 30_200)) * 0.8;
    let mut setup = clip_test_setup(playing(0, 0.0), value(click, 0.0).with_map(map));
    setup.to(5_000);
    let before = setup.handle.readings.unprepared_starts.get().lost;
    setup.to(jumps + 5_000);
    assert_eq!(setup.handle.readings.unprepared_starts.get().lost, before);
    lands(setup.mono_out(), jumps + 200, "a jump of the map");
}

/// A clip that is silent until a queued seek brings the position into it stays awake to prime for
/// it.
#[test]
fn a_silent_clip_is_primed_for_a_queued_seek_into_it() {
    let at = 20_010;
    let click = |n: usize| f64::from(u8::from(n == 200)) * 0.8;
    let mut setup = clip_test_setup(playing(0, 0.0), value(click, 10.0));
    setup.to(5_000);
    seek_at(&mut setup, 10.0, at);
    setup.to(at + 5_000);
    assert_eq!(setup.handle.readings.unprepared_starts.get().lost, 0);
    lands(setup.mono_out(), at + 200, "into a silent clip");
}

/// Jumps closer than a priming, a loop of the graph's largest block or a map that jumps every
/// thousand frames, are filled at unit step one after another with no step. No segment starts on
/// the source's first frame, which would enter at full over the side that fades.
#[test]
fn jumps_closer_than_a_priming_are_joined() {
    let map: Vec<Segment<Seconds>> = (0..20)
        .map(|k| Segment {
            start: Seconds::new(f64::from(k) * 1_000.0 / 48_000.0),
            source: Seconds::new(f64::from(k % 5 + 1) * 3_016.0 / 48_000.0),
            slope: SecondsPerSecond::new(1.0).unwrap(),
        })
        .collect();
    let jumping = value(tone, 0.0).with_map(TimeMap::new(map).unwrap());
    let region = (1_000.0 / BEAT as f64, 1_512.0 / BEAT as f64);
    for (transport, value) in [
        (playing(0, 0.0), jumping),
        (
            looped(playing(0, 0.0), region.0, region.1),
            value(tone, 0.0),
        ),
    ] {
        let mut setup = clip_test_setup(transport, value);
        setup.to(20_000);
        assert!(largest_step(setup.mono_out()) < STEP);
    }
}

/// A clip at `rate` rolling from beat 0 with a click at source frame `click`, and a loop of 600
/// frames from frame `region` set once it sounds.
fn with_a_short_loop(rate: f64, click: usize, region: usize) -> Stretched {
    let at = move |n: usize| f64::from(u8::from(n == click)) * 0.8;
    let mut setup = clip_test_setup(playing(0, 0.0), value(at, 0.0).with_map(speed(rate)));
    setup.to(3_008);
    let beat = |frame: usize| frame as f64 / BEAT as f64;
    setup.command(loop_of(Some((beat(region), beat(region + 600)))));
    setup
}

/// A loop shorter than a priming that the position never wraps from, being past it, changes
/// nothing: a seek there is filled at unit step and then stretched.
#[test]
fn a_seek_past_a_short_loop_is_stretched() {
    for rate in [0.5, 2.0] {
        // 4 000 source frames past the target of the seek.
        let click = (12_000.0 * rate) as usize + 4_000;
        let mut setup = with_a_short_loop(rate, click, 1_000);
        setup.to(4_992);
        let before = setup.handle.readings.unprepared_starts.get().lost;
        setup.seek(12_000.0 / BEAT as f64);
        setup.to(4_992 + 12_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost,
            before + 1,
            "speed {rate}"
        );
        let frame = 4_992 + (4_000.0 / rate) as usize;
        lands(setup.mono_out(), frame, &format!("speed {rate}"));
    }
}

/// A seek to a place long before a short loop is stretched until the loop, which is filled at unit
/// step as one.
#[test]
fn a_seek_well_before_a_short_loop_is_stretched_until_it() {
    for rate in [0.5, 2.0] {
        let click = (8_000.0 * rate) as usize + 4_000;
        let mut setup = with_a_short_loop(rate, click, 18_000);
        setup.to(4_992);
        let before = setup.handle.readings.unprepared_starts.get().lost;
        setup.seek(8_000.0 / BEAT as f64);
        // The loop's start is 10 000 frames on.
        // Short of the loop's first wrap.
        setup.to(4_992 + 10_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost,
            before + 1,
            "speed {rate}"
        );
        let frame = 4_992 + (4_000.0 / rate) as usize;
        setup.to(4_992 + 10_000 + 6_000);
        lands(setup.mono_out(), frame, &format!("speed {rate}"));
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost,
            before + 2,
            "speed {rate}"
        );
    }
}

/// A jump of the time map outside a short loop is primed for.
#[test]
fn a_map_jump_past_a_short_loop_is_primed_for() {
    let jumps = 20_000;
    for rate in [0.5, 1.5] {
        let segment = |start: usize, source: usize| Segment {
            start: Seconds::new(start as f64 / 48_000.0),
            source: Seconds::new(source as f64 / 48_000.0),
            slope: SecondsPerSecond::new(rate).unwrap(),
        };
        let map: TimeMap<Seconds> = TimeMap::new([segment(0, 0), segment(jumps, 30_000)]).unwrap();
        // 3 000 source frames past the place jumped to.
        let click = |n: usize| f64::from(u8::from(n == 33_000)) * 0.8;
        let mut setup = clip_test_setup(playing(0, 0.0), value(click, 0.0).with_map(map));
        setup.to(3_008);
        let beat = |frame: usize| frame as f64 / BEAT as f64;
        setup.command(loop_of(Some((beat(1_000), beat(1_600)))));
        setup.to(5_000);
        let before = setup.handle.readings.unprepared_starts.get().lost;
        setup.to(jumps + 12_000);
        assert_eq!(
            setup.handle.readings.unprepared_starts.get().lost,
            before,
            "speed {rate}"
        );
        let frame = jumps + (3_000.0 / rate) as usize;
        lands(setup.mono_out(), frame, &format!("speed {rate}"));
    }
}

/// A clip filled at unit step in a short loop is stretched again once the loop is off. At speed
/// 0.5, whichever frame it is turned off on, an attack 3 000 frames on is kept.
#[test]
fn a_clip_is_stretched_again_after_a_short_loop() {
    for (rate, frames) in [(0.5, 256), (2.0, 1)] {
        for late in 0..frames {
            let off = 9_984 + late;
            // The loop wraps from 6 600 to 6 000, on to the position that the loop is left at.
            let behind = off - (6_000 + (off - 6_000) % 600);
            let click = (10_384.0 * rate) as usize;
            let mut setup = with_a_short_loop(rate, click, 6_000);
            setup.to(off);
            setup.command(loop_of(None));
            setup.to(off + 8_000);
            let context = format!("speed {rate}, off {late} late");
            lands(setup.mono_out(), 10_384 + behind, &context);
        }
    }
}

/// The frames of `after` by which an attack that many frames past a seek that nothing was primed
/// for is not kept, at a speed of `rate`.
fn unkept_attacks_after_a_seek(rate: f64, after: impl Iterator<Item = usize>) -> Vec<usize> {
    let (at, target) = (9_984, 4_000);
    after
        .filter(|&after| {
            let click = ((target + after) as f64 * rate).round() as usize;
            let value = value(move |n| f64::from(u8::from(n == click)) * 0.8, 0.0);
            let mut setup = clip_test_setup(playing(0, 0.0), value.with_map(speed(rate)));
            setup.to(at);
            setup.seek(target as f64 / BEAT as f64);
            setup.to(at + after + 3_200);
            !is_kept(setup.mono_out(), at + after)
        })
        .collect()
}

/// Up to speed 1, the unit-step fill of a seek that nothing was primed for ends in a vocoder that
/// keeps every click from where the fill has not played the source: below speed 1 it has looked
/// for transients ahead.
#[test]
fn attacks_after_a_unit_step_fill_are_kept() {
    for rate in [0.25, 0.5, 0.65, 0.8, 0.9, 1.0] {
        // The fill plays 768 source frames, which the path takes 3 072 frames over at 0.25.
        let unkept = unkept_attacks_after_a_seek(rate, (3_400..6_000).step_by(97));
        assert_eq!(unkept, [], "speed {rate}");
    }
}

/// Nearer the fill, what it has played is heard twice or skipped, and some attacks with it: no
/// more of 76 than this.
#[test]
fn few_attacks_near_a_unit_step_fill_are_lost() {
    for (rate, most) in [
        (0.25, 71),
        (0.5, 40),
        (0.65, 25),
        (0.8, 6),
        (1.25, 30),
        (2.0, 56),
        (4.0, 60),
    ] {
        let unkept = unkept_attacks_after_a_seek(rate, (0..2_800).step_by(37));
        assert!(unkept.len() <= most, "speed {rate}: {unkept:?}");
    }
}

/// Queues `commands`, publishes them once, and renders to frame `to` in blocks that a change falls
/// inside of. Returns the unit-step fills since.
fn unit_step_fills_of(setup: &mut Stretched, commands: Vec<Command>, to: usize) -> u64 {
    let before = setup.handle.readings.unprepared_starts.get().lost;
    let now = Frame::new(setup.output_frame() as u64);
    for command in commands {
        setup.machine.command(command, now).unwrap();
    }
    setup.transport.publish(setup.machine.transport().clone());
    setup.uncut_to(to, 384);
    setup.handle.readings.unprepared_starts.get().lost - before
}

fn at(frame: usize) -> At {
    At::Frame(Frame::new(frame as u64))
}

fn tempo_at(bpm: f64, frame: usize) -> Command {
    Command::Tempo {
        map: TempoMap::constant(Bpm::new(bpm).unwrap()),
        at: at(frame),
    }
}

/// A queued tempo that moves the path a little is followed with no unit-step fill, told of long
/// before its frame or once the frames there are made. One that moves it far is primed for when it
/// is known ahead, and filled at unit step when it is not.
#[test]
fn a_queued_tempo_is_followed_or_primed_for() {
    let change = 20_010;
    // The seconds before the playhead are 121 / 120 and 90 / 120 of what they were.
    for (bpm, notice, fills) in [
        (121.0, 9_000, 0),
        (121.0, 100, 0),
        (90.0, 9_000, 0),
        (90.0, 100, 1),
    ] {
        let moved = (change as f64 * 120.0 / bpm) as usize;
        let click = move |n: usize| f64::from(u8::from(n == moved + 4_000)) * 0.8;
        let mut setup = clip_test_setup(playing(0, 0.0), value(click, 0.0));
        setup.to(change - notice);
        let got = unit_step_fills_of(&mut setup, vec![tempo_at(bpm, change)], change + 8_000);
        assert_eq!(got, fills, "{bpm} told {notice} ahead");
        let context = format!("{bpm} told {notice} ahead");
        lands(setup.mono_out(), change + 4_000, &context);
    }
}

/// A tempo queued on a tone leaves no step.
#[test]
fn a_queued_tempo_leaves_no_step() {
    for (bpm, notice) in [(121.0, 9_000), (121.0, 100), (90.0, 9_000), (90.0, 100)] {
        let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
        setup.to(20_010 - notice);
        unit_step_fills_of(&mut setup, vec![tempo_at(bpm, 20_010)], 30_000);
        assert!(
            largest_step(setup.mono_out()) < STEP,
            "{bpm} told {notice} ahead"
        );
    }
}

/// A seek inside a block is primed for, though it goes to the place the position is on.
#[test]
fn a_queued_seek_inside_a_block_is_primed_for() {
    let change = 20_010;
    for target in [30_000, change] {
        let click = move |n: usize| f64::from(u8::from(n == target + 4_000)) * 0.8;
        let mut setup = clip_test_setup(playing(0, 0.0), value(click, 0.0));
        setup.to(5_000);
        let seek = Command::Seek {
            to: Beat::new(target as f64 / BEAT as f64),
            at: at(change),
        };
        assert_eq!(
            unit_step_fills_of(&mut setup, vec![seek], change + 8_000),
            0
        );
        lands(setup.mono_out(), change + 4_000, "after the seek");
    }
}

/// A stop fades the frames it cuts, and a start after it is primed for: both inside blocks, and
/// with no more published. The loop's wraps after it are primed for too.
#[test]
fn a_queued_stop_fades_and_the_start_after_it_is_primed_for() {
    let (stop, start) = (20_010, 30_010);
    let mut setup = clip_test_setup(playing(0, 0.0), value(rough, 0.0));
    setup.to(5_000);
    let region = tutti_timeline::LoopRegion::new(Beat::new(0.0), Beat::new(0.5)).unwrap();
    let commands = vec![
        Command::Stop {
            at: at(stop),
            mode: StopMode::Stop,
        },
        Command::Loop {
            region: Some(region),
            at: at(start),
        },
        Command::Play { at: at(start) },
    ];
    assert_eq!(unit_step_fills_of(&mut setup, commands, start + 28_000), 0);
    let out = setup.mono_out();
    near(out, stop..stop + 64, 2e-3, |n| tail(rough(n), n - stop));
    near(out, stop + 64..start, 1e-12, |_| 0.0);
    // The start and the wraps are those of a clip that stood there and is started on the frame.
    let mut live = self::clip_test_setup(looped(stopped(0.0), 0.0, 0.5), value(rough, 0.0));
    live.to(start);
    live.play();
    live.to(start + 28_000);
    assert_eq!(live.handle.readings.unprepared_starts.get().lost, 0);
    near(out, start..start + 28_000, 1e-6, |n| live.mono_out()[n]);
}

/// A full queue in one block, and in the block after nothing of it is left over.
#[test]
fn a_block_takes_a_full_queue() {
    let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    setup.to(5_000);
    let seeks = (0..tutti_timeline::Machine::CAPACITY).map(|k| Command::Seek {
        to: Beat::new((k % 5) as f64 / 8.0),
        at: at(5_010 + 10 * k),
    });
    unit_step_fills_of(&mut setup, seeks.collect(), 12_000);
    let last = tutti_timeline::Machine::CAPACITY - 1;
    let from = 5_010 + 10 * last;
    let target = last % 5 * BEAT / 8;
    near(setup.mono_out(), from + 3_000..from + 6_000, 0.05, |n| {
        tone(n - from + target)
    });
}

/// A tempo queued with a seek that is filled at unit step, wherever it falls in the unit-step fill
/// or after it, leaves no step.
#[test]
fn a_queued_tempo_in_or_after_a_unit_step_fill_leaves_no_step() {
    let seek_on = 13_609;
    for bpm in [108.0, 90.0] {
        for gap in (100..2_000).step_by(20) {
            let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
            setup.to(seek_on);
            let seek = Command::Seek {
                to: Beat::new(1.191),
                at: at(seek_on),
            };
            unit_step_fills_of(&mut setup, vec![seek, tempo_at(bpm, seek_on + gap)], 20_000);
            let step = largest_step(setup.mono_out());
            assert!(step < STEP, "{bpm} after {gap} frames: {step}");
        }
    }
}

/// What a machine publishes as changes pass says nothing new: a jump the vocoder has come to
/// stays one.
#[test]
fn a_transport_published_again_leaves_a_queued_jump() {
    for gap in (100..2_000).step_by(20) {
        let start = 12_516;
        let mut setup = clip_test_setup(stopped(0.0), value(tone, 0.25));
        let commands = [
            Command::Seek {
                to: Beat::new(0.764),
                at: at(5_135),
            },
            Command::Play { at: at(start) },
            tempo_at(140.0, start + gap),
        ];
        for command in commands {
            setup.machine.command(command, Frame::ZERO).unwrap();
        }
        setup.transport.publish(setup.machine.transport().clone());
        while setup.frame() < 20_000 {
            let now = Frame::new(setup.frame() as u64);
            if let Some(transport) = setup.machine.advance(now) {
                setup.transport.publish(transport.clone());
            }
            setup.uncut_to(setup.frame() + 1, 384);
        }
        let step = largest_step(&setup.mono_out()[start + 64..]);
        assert!(step < STEP, "after {gap} frames: {step}");
    }
}

/// A seek is primed for though a tempo is queued to come within what the priming reads.
#[test]
fn a_tempo_queued_after_a_queued_seek_leaves_it_primed_for() {
    for gap in [500, 951, 2_000, 20_000] {
        let seek_on = 13_609;
        let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
        setup.to(5_000);
        let seek = Command::Seek {
            to: Beat::new(1.191),
            at: at(seek_on),
        };
        let commands = vec![seek, tempo_at(108.0, seek_on + gap)];
        assert_eq!(
            unit_step_fills_of(&mut setup, commands, seek_on + 100),
            0,
            "{gap}"
        );
    }
}

/// Tempos queued close to each other, each of which the vocoder could follow, are filled at unit
/// step where they add up to more, as those that come unannounced are.
#[test]
fn small_queued_tempos_that_add_up_are_filled_at_unit_step() {
    let tempos = || (0..16).map(|k| (119.0 - k as f64, 30_000 + 70 * k));
    let mut told = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    told.to(29_000);
    let commands = tempos().map(|(bpm, on)| tempo_at(bpm, on)).collect();
    let bridged = unit_step_fills_of(&mut told, commands, 34_000);
    let mut live = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    live.to(29_000);
    let before = live.handle.readings.unprepared_starts.get().lost;
    for (bpm, on) in tempos() {
        live.to(on);
        live.command(tempo(bpm));
    }
    live.to(34_000);
    assert_eq!(
        bridged,
        live.handle.readings.unprepared_starts.get().lost - before
    );
    assert!(bridged > 0);
    assert!(largest_step(told.mono_out()) < STEP);
}

/// A unit-step fill that goes on for a jump that comes soon is moved to the path's place, once the
/// jump is near, with no step.
#[test]
fn a_unit_step_fill_that_waited_for_a_queued_jump_moves_with_no_step() {
    let mut setup = clip_test_setup(stopped(0.0), value(tone, 0.25));
    let commands = vec![
        Command::Play { at: at(123) },
        tempo_at(111.0, 359),
        Command::Stop {
            at: at(16_887),
            mode: StopMode::Pause,
        },
        Command::Play { at: at(18_886) },
        tempo_at(113.0, 20_214),
        tempo_at(135.0, 23_120),
    ];
    unit_step_fills_of(&mut setup, commands, 24_000);
    let step = largest_step(&setup.mono_out()[19_000..]);
    assert!(step < STEP, "{step}");
}

/// A tempo the vocoder could follow, told a little ahead of its frame, moves what a unit-step fill
/// reads with no step.
#[test]
fn a_small_tempo_told_in_a_unit_step_fill_leaves_no_step() {
    let seek_on = 10_226;
    for bpm in [119.0, 121.0, 122.0] {
        for gap in (100..1_200).step_by(20) {
            let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
            setup.to(seek_on);
            setup.seek(1.0);
            setup.to(seek_on + gap - 64);
            unit_step_fills_of(&mut setup, vec![tempo_at(bpm, seek_on + gap)], 14_000);
            let step = largest_step(setup.mono_out());
            assert!(step < STEP, "{bpm} after {gap} frames: {step}");
        }
    }
}

/// The transport published again as it is, under a unit-step fill and after a tempo that was
/// followed in it, changes nothing.
#[test]
fn a_transport_published_again_leaves_a_unit_step_fill() {
    let audio = ClipAudio::Float(audio(100_000, 1, |n, _| tone(n) as f32));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    let value = ClipValue::new(audio, layout, Beat::new(0.0));
    for after in [64, 384] {
        let mut setup = clip_test_setup(stopped(0.0), value.clone());
        setup.to(470);
        setup.play();
        setup.to(40_109);
        setup.seek(1.965);
        setup.to(40_924);
        setup.command(tempo(132.0));
        setup.to(40_924 + after);
        let same = setup.machine.transport().clone();
        setup.transport.publish(same);
        setup.to(45_000);
        let step = largest_step(&setup.mono_out()[1_000..]);
        assert!(step < STEP, "again after {after} frames: {step}");
    }
}

/// A seek onto the place playback is on, told of a little ahead under a unit-step fill, leaves no
/// step.
#[test]
fn a_seek_in_place_told_in_a_unit_step_fill_leaves_no_step() {
    let on = 28_000;
    for seek_on in (on + 10..on + 700).step_by(30) {
        let half = value(tone, 0.0).with_map(speed(0.5));
        let mut setup = clip_test_setup(playing(0, 0.0), half);
        setup.to(on - 400);
        setup.seek(0.5);
        setup.to(seek_on - 54);
        let seek = Command::Seek {
            to: setup
                .machine
                .transport()
                .position_at(Frame::new(seek_on as u64))
                .beat,
            at: at(seek_on),
        };
        unit_step_fills_of(&mut setup, vec![seek], on + 5_000);
        let step = largest_step(setup.mono_out());
        assert!(step < STEP, "on {seek_on}: {step}");
    }
}

/// A queued seek taken over for in the frames composed ahead stays so when the transport is
/// published again as it is: not a bit differs.
#[test]
fn a_transport_published_again_leaves_a_jump_taken_over_for() {
    let change = 20_010;
    let render = |again: Option<usize>| {
        let mut setup = clip_test_setup(playing(0, 0.0), value(rough, 0.0));
        setup.to(5_000);
        let seek = Command::Seek {
            to: Beat::new(0.25),
            at: at(change),
        };
        unit_step_fills_of(&mut setup, vec![seek], change - 90);
        for on in change - 90..change + 90 {
            if again == Some(on) {
                let same = setup.machine.transport().clone();
                setup.transport.publish(same);
            }
            setup.uncut_to(on + 1, 1);
        }
        setup.uncut_to(change + 4_000, 64);
        setup.mono_out().to_vec()
    };
    let want = render(None);
    for on in [change - 80, change - 40, change - 1, change + 20] {
        assert!(render(Some(on)) == want, "again on {on}");
    }
}

/// Renders blocks of `block` frames, the last shorter, up to `to`, and is the frame there.
fn go(setup: &mut Stretched, to: usize, block: usize) -> Frame {
    while setup.frame() < to {
        let frames = (to - setup.frame()).min(block);
        setup.uncut_to(setup.frame() + 1, frames);
    }
    Frame::new(to as u64)
}

/// A change told of just after the vocoder has taken over from a unit-step fill does not start that
/// unit-step fill again.
#[test]
fn a_tempo_told_as_a_unit_step_fill_ends_leaves_no_step() {
    for last in [106.0, 122.0, 132.0] {
        for told in 19_920..19_945 {
            let mut setup = clip_test_setup(stopped(0.0), value(tone, 0.0));
            let seek = Command::Seek {
                to: Beat::new(0.245),
                at: at(18_862),
            };
            for (on, command) in [
                (16_145, Command::Play { at: at(16_209) }),
                (18_861, seek),
                (19_177, tempo_at(119.0, 19_180)),
                (19_228, tempo_at(118.5, 19_710)),
                (told, tempo_at(last, 19_996)),
            ] {
                let now = go(&mut setup, on, 64);
                setup.machine.command(command, now).unwrap();
                setup.transport.publish(setup.machine.transport().clone());
            }
            go(&mut setup, 24_000, 64);
            let step = largest_step(setup.mono_out());
            assert!(step < STEP, "{last} told on {told}: {step}");
        }
    }
}

/// A queued stop that is taken back leaves nothing of it, whatever is published after.
#[test]
fn a_queued_stop_taken_back_leaves_no_step() {
    fn tell(setup: &mut Stretched, command: Command, on: usize) {
        let now = go(setup, on, 384);
        setup.machine.advance(now);
        setup.machine.command(command, now).unwrap();
        setup.transport.publish(setup.machine.transport().clone());
    }
    for later in (300..380).step_by(8) {
        let mut setup = clip_test_setup(stopped(0.0), value(tone, 0.0));
        tell(&mut setup, Command::Play { at: at(23_967) }, 23_949);
        let stop = Command::Stop {
            at: at(25_257),
            mode: StopMode::Pause,
        };
        tell(&mut setup, stop, 24_376);
        tell(&mut setup, tempo_at(102.0, 24_846), 24_846);
        let now = go(&mut setup, 24_924, 384);
        setup.machine.advance(now);
        let kept = setup.machine.transport().at(now).clone();
        setup.publish(tutti_timeline::Machine::new(kept).transport().clone());
        let on = 24_924 + later;
        let nothing = Command::Loop {
            region: None,
            at: at(on),
        };
        tell(&mut setup, nothing, on);
        go(&mut setup, 29_000, 384);
        let step = largest_step(&setup.mono_out()[24_100..]);
        assert!(step < STEP, "{later} frames after: {step}");
    }
}

#[test]
fn a_check_changes_nothing_until_it_is_set() {
    let mut checked = clip_test_setup(playing(0, 0.0), value(rough, 0.0));
    let mut unchanged = clip_test_setup(playing(0, 0.0), value(rough, 0.0));
    let applied = checked.handle.running().generation;
    // Half a second later, so silent now.
    let later = checked.handle.check(value(rough, 1.0)).unwrap();
    for _ in 0..8 {
        checked.block(512);
        unchanged.block(512);
    }
    assert!(checked.out[0].iter().any(|x| x.abs() > 0.1));
    assert_eq!(checked.out[0], unchanged.out[0]);

    let set = checked.handle.set_checked(later);
    for _ in 0..8 {
        checked.block(512);
    }
    assert_eq!(checked.handle.running().generation, set);
    assert_ne!(set, applied);
    assert_eq!(checked.out[0].last(), Some(&0.0));

    let too_fast = checked.handle.check(value(rough, 0.0).with_map(speed(5.0)));
    assert!(matches!(too_fast, Err(ClipError::Speed { .. })));
}

#[test]
fn a_fork_plays_the_value_that_is_set() {
    let mut first = clip_test_setup(playing(0, 0.0), value(rough, 0.0));
    let transport = Publisher::new(playing(0, 0.0));
    let fork = first.handle.fork(&transport);
    let (node, handle) = fork.unwrap();
    // Each at the same place in the hop, as two graphs that give them the same keys have them.
    let mut second = ClipTestSetup::over(&mut Keyed::new(node, 1), handle, transport);
    for _ in 0..8 {
        first.block(512);
        second.block(512);
    }
    assert!(first.out[0].iter().any(|x| x.abs() > 0.1));
    assert_eq!(first.out[0], second.out[0]);
}

/// A clip that sounds is ready, also inside a loop too short to prime its vocoder for: a program
/// that seeks and waits for readiness must not wait until the loop is taken off.
#[test]
fn a_clip_that_sounds_in_a_very_short_loop_is_ready_after_a_seek() {
    // 2 000 frames: shorter than a priming.
    let length = 2_000.0 / BEAT as f64;
    let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    setup.to(10_000);
    // A short loop is set where the song plays, well inside the clip.
    let from = 12_000.0 / BEAT as f64;
    setup.command(loop_of(Some((from, from + length))));
    setup.to(48_000);
    assert!(setup.handle.controls.is_ready(), "it loops and is ready");
    setup.seek(from + length / 2.0);
    // Ten seconds, 240 times round the loop.
    setup.to(528_000);
    let last = &setup.mono_out()[520_000..528_000];
    let peak = last
        .iter()
        .fold(0.0f64, |peak, sample| peak.max(sample.abs()));
    assert!(peak > 0.1, "the clip sounds: peak {peak}");
    assert!(
        setup.handle.controls.is_ready(),
        "sounding for ten seconds after the seek, and not ready"
    );
}

/// The same for a song that starts to roll inside such a loop, with no seek.
#[test]
fn a_clip_that_starts_to_roll_in_a_very_short_loop_is_ready() {
    let length = 2_000.0 / BEAT as f64;
    let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    setup.command(loop_of(Some((0.0, length))));
    setup.to(96_000);
    assert!(setup.handle.controls.is_ready());
}

/// A queued change takes the song to a short loop that it is already past: it will not go round
/// that one, so the vocoder is still to take over, and the clip is not ready.
#[test]
fn a_clip_in_a_short_loop_that_a_queued_change_ends_is_not_ready() {
    let length = 2_000.0 / BEAT as f64;
    let mut setup = clip_test_setup(playing(0, 0.0), value(tone, 0.0));
    setup.to(10_000);
    let from = 12_000.0 / BEAT as f64;
    setup.command(loop_of(Some((from, from + length))));
    setup.to(48_000);
    // Another short loop, behind where the song is, from half a second on.
    let region = tutti_timeline::LoopRegion::new(Beat::new(0.0), Beat::new(length));
    setup.command(Command::Loop {
        region,
        at: At::Frame(Frame::new(72_000)),
    });
    setup.seek(from + length / 2.0);
    setup.to(60_000);
    assert!(
        !setup.handle.controls.is_ready(),
        "ready before the loop is left"
    );
    setup.to(120_000);
    assert!(setup.handle.controls.is_ready());
}

/// Once a clip that sounds is ready, going round a loop does not take that back, though not every
/// wrap is primed for: rendering longer cannot change it.
#[test]
fn readiness_does_not_go_back_in_a_loop() {
    // Loops a little longer than a priming looks ahead, and one with silence before its wrap.
    for length in [5_000, 8_000, 48_000] {
        for block in [64, 441, 512] {
            let value = value(tone, 0.0).with_length(BeatDuration::new(8.0));
            let mut setup = clip_test_setup(playing(0, 0.0), value);
            setup.command(loop_of(Some((0.0, length as f64 / BEAT as f64))));
            let mut was_ready = false;
            for n in 0..200_000 / block {
                setup.block(block);
                let ready = setup.handle.controls.is_ready();
                assert!(
                    ready || !was_ready,
                    "a loop of {length}, blocks of {block}: ready, then not after block {n}"
                );
                was_ready = ready;
            }
            assert!(
                was_ready,
                "a loop of {length}, blocks of {block}: never ready"
            );
        }
    }
}
