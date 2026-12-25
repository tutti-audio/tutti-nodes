//! A stretched clip: what it plays at a speed, when it is ready, and what each change costs. At
//! 120 BPM a beat is 24 000 frames.

use crate::rig::*;
use std::sync::Arc;
use tutti_buffers::ChannelMap;
use tutti_dsp_sample::SampleLayout;
use tutti_dsp_window::CosineWindow;
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_dsp_stft::{
    ColaGeometry, HopOffset, HopSize, StftGeometry, Transients, WindowLength,
};
use tutti_nodes_clip::{
    ClipAudio, ClipError, Publisher, StretchedClip, StretchedClipHandle, StretchedClipValue,
    VocoderSettings,
};
use tutti_timeline::{Playback, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, SampleRate, Samples, Seconds};

type Stretched = Rig<f32, StretchedClipHandle<f32>>;

fn settings(index: u32) -> VocoderSettings {
    VocoderSettings::new(HopOffset::spread(index))
}

fn rig_of(at: Transport, settings: VocoderSettings) -> Stretched {
    let transport = Publisher::new(at);
    let (mut node, handle) = StretchedClip::new(
        &RenderConfig::default(),
        ChannelMap::MONO,
        &transport,
        settings,
    );
    Rig::over(&mut node, handle, transport)
}

fn rig(at: Transport, value: StretchedClipValue<f32>) -> Stretched {
    let mut rig = rig_of(at, settings(1));
    rig.handle.set(value).unwrap();
    rig
}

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

fn value(at: impl Fn(usize) -> f64, start: f64) -> StretchedClipValue<f32> {
    let audio = ClipAudio::Float(audio(FRAMES, 1, |n, _| at(n) as f32));
    let layout = SampleLayout::new(audio.frames()).unwrap();
    StretchedClipValue::new(audio, layout, Beat::new(start))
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
    let mut rig = rig(playing(0, 0.0), value(rough, 0.25));
    rig.to(16_000);
    near(rig.mono_out(), 0..6_000, 1e-12, |_| 0.0);
    near(rig.mono_out(), 6_000..16_000, 2e-3, |n| rough(n - 6_000));
}

/// Half speed lasts twice as long and keeps the tone's frequency.
#[test]
fn half_speed_doubles_the_length_and_keeps_the_pitch() {
    let value = value(tone, 0.0)
        .with_map(speed(0.5))
        .with_length(BeatDuration::new(3.0));
    let mut rig = rig(playing(0, 0.0), value);
    rig.to(73_000);
    let out = rig.mono_out();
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
            let mut rig = rig(playing(0, 0.0), value);
            rig.to(at + 3_000);
            let (centroid, furthest) = click_at(rig.mono_out(), at);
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

/// A clip given its value [`lead`](VocoderSettings::lead) frames before it sounds primes in time
/// at every speed and offset. One given it just before primes in one block, is counted, and
/// renders the same bits.
#[test]
fn a_clip_given_its_lead_primes_in_time_and_one_without_sounds_the_same() {
    let start = 24_000;
    let lead = settings(0).lead(Samples::new(64)).get();
    let render = |rate: f64, index: u32, given: usize| {
        let mut rig = rig_of(playing(0, 0.0), settings(index));
        rig.to(given);
        rig.handle
            .set(value(rough, 1.0).with_map(speed(rate)))
            .unwrap();
        rig.to(start + 4_000);
        let late = rig.handle.late_primings().lost;
        assert_eq!(rig.handle.unprimed_jumps().lost, 0);
        (late, rig.mono_out()[start..].to_vec())
    };
    for rate in [0.25, 1.0, 2.0, 4.0] {
        for index in [0, 1, 3] {
            let (late, timely) = render(rate, index, start - lead);
            assert_eq!(late, 0, "speed {rate}, offset {index}");
            let (late, hurried) = render(rate, index, start - 100);
            assert_eq!(late, 1, "speed {rate}, offset {index}");
            assert_eq!(timely.iter().zip(&hurried).position(|(a, b)| a != b), None);
        }
    }
}

/// Stopped on a beat, a clip is prepared once it has primed, which takes blocks; then playback
/// rolls, and it is on its source from that frame: at the head of the clip, in its middle and at
/// speed 4. How long the locate took changes no bit.
#[test]
fn after_a_locate_the_first_frame_is_already_right() {
    let lead = settings(1).lead(Samples::new(64)).get();
    for (beat, rate) in [(0.0, 1.0), (0.5, 1.0), (0.25, 4.0)] {
        let render = |stopped_for: usize| {
            let mut rig = rig(stopped(beat), value(rough, 0.0).with_map(speed(rate)));
            rig.block(64);
            assert_eq!(rig.handle.prepared(), None, "it has not primed yet");
            rig.to(lead);
            let count = rig.transport.current().locates();
            assert_eq!(rig.handle.prepared(), Some(count));
            rig.to(stopped_for);
            let roll = rig.frame();
            rig.publish(playing(roll, beat));
            rig.to(roll + 8_000);
            assert_eq!(rig.handle.late_primings().lost, 0);
            rig.mono_out()[roll..].to_vec()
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
    let mut rig = rig(stopped(0.5), value(rough, start));
    rig.to(settings(1).lead(Samples::new(64)).get());
    let roll = rig.frame();
    rig.publish(playing(roll, 0.5));
    rig.to(roll + 6_000);
    assert_eq!(rig.handle.late_primings().lost, 0);
    let out = &rig.mono_out()[roll..];
    near(out, 0..500, 1e-12, |_| 0.0);
    near(out, 500..6_000, 2e-3, |n| rough(n - 500));
}

/// Other audio set while the clip sounds is primed in one block, counted, and joined with no
/// step.
#[test]
fn other_audio_is_primed_at_once_and_joined() {
    let mut rig = rig(playing(0, 0.0), value(tone, 0.0));
    rig.to(10_000);
    let late = rig.handle.late_primings().lost;
    rig.handle.set(value(|n| tone(n + 16), 0.0)).unwrap();
    rig.to(14_000);
    assert_eq!(rig.handle.late_primings().lost, late + 1);
    assert!(largest_step(rig.mono_out()) < STEP);
    near(rig.mono_out(), 10_064..14_000, 2e-3, |n| tone(n + 16));
}

/// Where blocks are cut changes no bit: at a start, a wrap inside the clip and the clip's end.
#[test]
fn block_length_changes_no_bit() {
    let render = |block: usize| {
        let value = value(rough, 0.25)
            .with_map(speed(1.5))
            .with_length(BeatDuration::new(1.0));
        let mut rig = rig(looped(playing(0, 0.0), 0.0, 1.0), value);
        while rig.frame() < 50_000 {
            rig.block(block.min(50_000 - rig.frame()));
        }
        rig.mono_out().to_vec()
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

/// A wrap of the loop inside a clip is taken without priming and counted, and nothing is cut: no
/// step is larger than the tone's own. Nor is one at the clip's end, a stop or a new gain.
#[test]
fn no_splice_steps() {
    // The loop wraps a third of the way into a period, so the two sides differ.
    let wraps_at = 10_021.0 / BEAT as f64;
    let value_of = || value(tone, 0.0).with_length(BeatDuration::new(2.0));
    let mut looping = rig(looped(playing(0, 0.0), 0.0, wraps_at), value_of());
    looping.to(64);
    // The clip was due at once, with no lead.
    let late = looping.handle.late_primings();
    looping.to(25_000);
    assert_eq!(looping.handle.unprimed_jumps().lost, 2);
    assert_eq!(looping.handle.late_primings(), late);
    assert!(largest_step(looping.mono_out()) < STEP);

    // One value, so that the new gain is all that changes.
    let first = value_of();
    let mut ending = rig(playing(0, 0.0), first.clone());
    // At a crest of the tone.
    ending.to(20_016);
    ending
        .handle
        .set(first.with_gain(tutti_units::Gain::new(0.5)))
        .unwrap();
    ending.to(49_000);
    assert!(largest_step(ending.mono_out()) < STEP);
    near(ending.mono_out(), 48_064..49_000, 1e-12, |_| 0.0);

    let mut stopping = rig(playing(0, 0.0), value_of());
    stopping.to(10_016);
    stopping.publish(stopped(0.5));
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
        let mut rig = rig(playing(0, 0.0), value);
        rig.to(10_000);
        let late = rig.handle.late_primings();
        rig.publish(tempo_from(beat, 150.0));
        rig.to(20_000);
        assert_eq!(rig.handle.unprimed_jumps().lost, 0, "from {from}");
        assert_eq!(rig.handle.late_primings(), late, "from {from}");
        assert!(largest_step(rig.mono_out()) < STEP, "from {from}");
    }
}

/// A transport that has played from beat 0 on frame 0, at 120 BPM up to `beat` and at `bpm` from
/// there.
fn tempo_from(beat: f64, bpm: f64) -> Transport {
    use tutti_tempo::{TempoMap, TempoPoint, Transition};
    let point = |beat: f64, bpm: f64| TempoPoint {
        beat: Beat::new(beat),
        tempo: tutti_units::Bpm::new(bpm).unwrap(),
        transition: Transition::Step,
    };
    Transport::new(
        TempoMap::new([point(0.0, 120.0), point(beat, bpm)]).unwrap(),
        Default::default(),
        RATE,
        Samples::new(512),
    )
    .with_playback(Playback::Playing {
        since: tutti_units::Frame::ZERO,
        from: Beat::ZERO,
    })
    .unwrap()
}

/// A speed under a quarter or over four is refused, as is a hop over a quarter of its window.
#[test]
fn what_the_vocoder_cannot_follow_is_refused() {
    let mut rig = rig_of(stopped(0.0), settings(0));
    for (rate, refused) in [(0.2, true), (0.25, false), (4.0, false), (4.5, true)] {
        let set = rig.handle.set(value(tone, 0.0).with_map(speed(rate)));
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
        settings(0).with_geometry(ColaGeometry::try_from(shape).unwrap())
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
    let value = StretchedClipValue::new(audio, layout, Beat::new(0.0));
    let mut rig = rig(playing(0, 0.0), value.clone());
    rig.to(8_000);
    let late = rig.handle.late_primings();
    rig.handle
        .set(value.with_gain(tutti_units::Gain::new(0.5)))
        .unwrap();
    rig.to(16_000);
    assert_eq!(rig.handle.late_primings(), late);
    assert_eq!(rig.handle.unprimed_jumps().lost, 0);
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
        let mut rig = rig(playing(0, 0.0), value);
        rig.to(start + length + 1_000);
        rig.mono_out().to_vec()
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
    let mut rig = rig(playing(0, 0.0), value(tone, 0.0));
    rig.to(10_016);
    let late = rig.handle.late_primings().lost;
    // A quarter of a period on in the source from where it was.
    rig.publish(playing(10_016, 10_032.0 / BEAT as f64));
    rig.to(14_000);
    assert!(largest_step(rig.mono_out()) < STEP);
    near(rig.mono_out(), 11_200..14_000, 2e-3, |n| tone(n + 16));
    assert_eq!(rig.handle.late_primings().lost, late + 1);
    assert_eq!(rig.handle.unprimed_jumps().lost, 0);
}

/// A change of the graph's latency moves the output frames on or back under a playing clip: it is
/// joined with no step, within what the vocoder has made or past it.
#[test]
fn a_skip_of_the_output_frames_is_joined() {
    // What each costs: a jump within what the vocoder has made, a priming past it.
    for (skipped, primed, jumped) in [(16, 0, 1), (4_112, 1, 0), (-16, 0, 1), (-4_080, 1, 0)] {
        let mut rig = rig(playing(0, 0.0), value(tone, 0.0));
        rig.to(10_016);
        let late = rig.handle.late_primings().lost;
        rig.skip(skipped);
        rig.to(14_000);
        assert!(largest_step(rig.mono_out()) < STEP, "{skipped}");
        near(rig.mono_out(), 11_200..14_000, 2e-3, |n| {
            tone((n as i64 + skipped) as usize)
        });
        assert_eq!(
            (
                rig.handle.late_primings().lost - late,
                rig.handle.unprimed_jumps().lost
            ),
            (primed, jumped),
            "{skipped}"
        );
    }
}

/// A locate to where the playhead already is moves no position, but what follows is another
/// vocoder's: its phases are not those of the frames composed, so the two are joined.
#[test]
fn a_locate_in_place_is_joined() {
    let value = value(tone, 0.0).with_map(speed(1.5));
    let mut rig = rig(playing(0, 0.0), value);
    rig.to(10_016);
    rig.publish(playing(10_016, 10_016.0 / BEAT as f64));
    rig.to(14_000);
    assert!(largest_step(rig.mono_out()) < STEP);
}
