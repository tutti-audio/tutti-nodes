//! A stretched clip over the pages of a source: with its pages in it renders what a stretched clip
//! over memory renders, and it asks for the pages its vocoder reads. At 120 BPM a beat is 24 000
//! frames.

use crate::clip_test_setup::*;
use crate::drive::{
    Built, ClipFeeder, ClipHandle, ClipValue, StreamedClipHandle, memory_clip, streamed_clip,
};
use crate::streamed::{capacity, load};
use arc_lend::Publisher;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap};
use tutti_dsp_sample::{ReadRate, SampleLayout};
use tutti_nodes_clip::tutti_stream::MemorySource;
use tutti_nodes_clip::{ClipAudio, ClipError, StreamCapacity, VocoderSettings};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Samples, Seconds};

/// More pages than the clip's slots hold, so that the whole sound is never kept.
const FRAMES: usize = 400_000;

fn settings() -> VocoderSettings {
    VocoderSettings::new()
}

/// A tone under noise, every frame and channel its own.
fn take() -> Arc<AudioBuf<f32>> {
    audio(FRAMES, 2, |n, c| {
        let mixed = (((n * 2 + c) as u32) ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
        let noise = f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5;
        (0.3 * (n as f64 * 0.098).sin() + 0.25 * noise) as f32
    })
}

fn speed(speed: f64) -> TimeMap<Seconds> {
    TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerSecond::new(speed).unwrap(),
    }])
    .unwrap()
}

fn layout() -> SampleLayout {
    SampleLayout::new(Samples::new(FRAMES)).unwrap()
}

/// Pages of 1024 frames and 50 ms of lookahead, up to a speed of 4: little more than what the
/// clip reads.
fn tight() -> StreamCapacity {
    StreamCapacity {
        lookahead: Seconds::new(0.05),
        margin: Seconds::new(0.05),
        max_speed: ReadRate::clamped(4.0),
        ..capacity(1_024)
    }
}

struct Streaming {
    setup: ClipTestSetup<f32, StreamedClipHandle>,
    feeder: ClipFeeder,
}

impl Streaming {
    fn new(at: Transport, rate: f64, start: f64) -> Self {
        Self::over(take(), at, rate, start)
    }

    fn over(audio: Arc<AudioBuf<f32>>, at: Transport, rate: f64, start: f64) -> Self {
        let transport = Publisher::new(at);
        let (mut node, handle, feeder) = streamed_clip(
            ChannelMap::STEREO,
            &transport,
            MemorySource::new(audio),
            tight(),
            Built::Kept(settings()),
        )
        .unwrap();
        let value = ClipValue::streamed(layout(), Beat::new(start)).with_map(speed(rate));
        handle.set(value).unwrap();
        Self {
            setup: ClipTestSetup::over(&mut node, handle, transport),
            feeder,
        }
    }

    /// Blocks of 64 frames up to `to`, each after the feeder has sent what it needs.
    fn to(&mut self, to: usize) {
        while self.setup.frame() < to {
            load(&mut self.feeder);
            self.setup.block(64.min(to - self.setup.frame()));
        }
    }
}

fn memory(at: Transport, rate: f64, start: f64) -> ClipTestSetup<f32, ClipHandle> {
    let transport = Publisher::new(at);
    let (mut node, handle) = memory_clip(ChannelMap::STEREO, &transport, Built::Kept(settings()));
    let value =
        ClipValue::new(ClipAudio::Float(take()), layout(), Beat::new(start)).with_map(speed(rate));
    handle.set(value).unwrap();
    ClipTestSetup::over(&mut node, handle, transport)
}

#[track_caller]
fn same(streamed: &[Vec<f64>], memory: &[Vec<f64>]) {
    assert!(memory[0].iter().any(|x| x.abs() > 0.1));
    for (streamed, memory) in streamed.iter().zip(memory) {
        let first = streamed.iter().zip(memory).position(|(a, b)| a != b);
        assert_eq!(first, None);
    }
}

#[track_caller]
fn same_up_to(streamed: &[Vec<f64>], memory: &[Vec<f64>], end: usize) {
    for (streamed, memory) in streamed.iter().zip(memory) {
        let first = streamed[..end].iter().zip(memory).position(|(a, b)| a != b);
        assert_eq!(first, None);
    }
}

/// With little room beyond what the vocoder reads, and a feeder that keeps up, a streamed clip
/// renders the bits of one in memory and misses nothing: at the slowest and fastest speeds, from
/// its start and over a loop's wrap.
#[test]
fn with_its_pages_in_it_is_the_memory_clip() {
    for rate in [0.25, 1.0, 4.0] {
        for transport in [playing(0, 0.0), looped(playing(0, 0.0), 0.0, 1.0)] {
            let mut streamed = Streaming::new(transport.clone(), rate, 0.25);
            let mut whole = memory(transport.clone(), rate, 0.25);
            streamed.to(30_000);
            whole.to(30_000);
            assert_eq!(
                streamed.setup.handle.readings.missing.get().lost,
                0,
                "speed {rate}"
            );
            assert_eq!(
                streamed.setup.handle.readings.unprepared_starts.get(),
                whole.handle.readings.unprepared_starts.get(),
                "speed {rate}"
            );
            same(&streamed.setup.out, &whole.out);
        }
    }
}

/// A priming spread over blocks waits for its pages: the node is not prepared while the feeder
/// does not run, and once it has, a locate into the middle of the source at speed 4 rolls with
/// nothing late or missing, as a clip in memory does.
#[test]
fn a_locate_waits_for_the_pages_its_priming_reads() {
    let lead = settings().lead(Samples::new(64)).get();
    let mut streamed = Streaming::new(stopped(0.5), 4.0, 0.0);
    streamed.setup.to(2 * lead);
    assert_eq!(streamed.setup.handle.prepared(), None);
    streamed.to(4 * lead);
    let id = streamed.setup.transport.current().locate_id();
    assert_eq!(streamed.setup.handle.prepared(), Some(id));

    let roll = streamed.setup.frame();
    streamed.setup.roll_at(0.5);
    let mut whole = memory(stopped(0.5), 4.0, 0.0);
    whole.to(roll);
    whole.roll_at(0.5);
    streamed.to(roll + 8_000);
    whole.to(roll + 8_000);
    assert_eq!(
        streamed.setup.handle.readings.unprepared_starts.get().lost,
        0
    );
    assert_eq!(streamed.setup.handle.readings.missing.get().lost, 0);
    same(&streamed.setup.out, &whole.out);
}

/// A seek to pages that are not in is silent and counted as missing; from the first frame whose
/// pages are in, the clip is filled at unit step from where the map puts that frame.
#[test]
fn a_seek_past_the_pages_is_silent_until_they_arrive() {
    let at = 20_000;
    let mut streamed = Streaming::new(playing(0, 0.0), 2.0, 0.0);
    streamed.to(at);
    let missing = streamed.setup.handle.readings.missing.get().lost;
    streamed.setup.roll_at(1.5);
    // The feeder does not run.
    streamed.setup.to(at + 1_024);
    assert!(streamed.setup.out[0][at + 64..].iter().all(|&x| x == 0.0));
    assert!(streamed.setup.handle.readings.missing.get().lost >= missing + 1_024 - 64);
    let there = streamed.setup.frame();
    streamed.to(there + 1_000);
    let out = &streamed.setup.out[0];
    let first = there + out[there..].iter().position(|&x| x != 0.0).unwrap();
    // A side from silence is faded in from its first frame, whose gain is 0.
    let from = first - 1;
    let source = take();
    let position = 2 * (36_000 + from - at);
    for (n, &out) in out.iter().enumerate().take(from + 700).skip(from + 64) {
        let want = f64::from(source.as_planes().plane(0)[position + n - from]);
        assert!(
            (out - want).abs() < 1e-6,
            "frame {n}: {out} where {want} is expected"
        );
    }
}

/// Pages that come only after the vocoder was to take over leave it primed for a frame further
/// on: the source is played until then, and the two are joined there. The frames counted as
/// missing are those heard as silent, and those of the fades about them.
#[test]
fn a_unit_step_fill_whose_pages_come_late_takes_over_further_on() {
    // A tone alone, whose largest step is small.
    let tone = audio(FRAMES, 2, |n, _| {
        (0.3 * (n as f64 * std::f64::consts::TAU / 100.0).sin()) as f32
    });
    let at = 20_000;
    for late in [800, 1_500, 2_500] {
        let mut streamed = Streaming::over(tone.clone(), playing(0, 0.0), 4.0, 0.0);
        streamed.to(at);
        let before = streamed.setup.handle.readings.missing.get().lost;
        streamed.setup.roll_at(1.0);
        // The feeder does not run for longer than a unit-step fill.
        streamed.setup.to(at + late);
        streamed.to(at + 6_000);
        let out = &streamed.setup.out[0];
        let first = at + 64 + out[at + 64..].iter().position(|&x| x != 0.0).unwrap();
        let largest = out[first..]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f64::max);
        let silent = out[at + 64..].iter().filter(|&&x| x == 0.0).count() as u64;
        // The source is there for the first. Without the others, nothing here would be late.
        assert_eq!(silent > 0, late > 800, "{late}: {silent}");
        let counted = streamed.setup.handle.readings.missing.get().lost - before;
        // The stretched frames ask for what the vocoder reads ahead, so a source late enough
        // for that leaves a gap, which is counted with its fades and what the vocoder reads ahead
        // and rings on after it.
        // Past the gap, what the vocoder reads ahead and rings on (2 560 frames at these settings),
        // and at most the fades and the longer unit-step fill on top.
        let least = if silent > 0 { silent + 2_560 } else { 0 };
        let most = if silent > 0 { least + 1_024 } else { 0 };
        assert!(
            (least..=most).contains(&counted),
            "{late}: {counted} counted of {least}"
        );
        // The tone's own step and a fade's.
        assert!(
            largest < 0.0295 + 0.6 / 64.0,
            "{late}: {largest} from {first}"
        );
    }
}

/// A page that comes after the frames ahead were composed without it, and before any of their
/// fade is put out, with no splice under way there, leaves a kept pitch too as a page that came
/// before they were composed: the
/// vocoder renders those frames a second time, and nothing is lost.
#[test]
fn a_late_page_that_comes_before_its_fade_leaves_no_trace() {
    for rate in [0.25, 1.0, 4.0] {
        let late = |arrives: usize| {
            let mut streamed = Streaming::new(playing(0, 0.0), rate, 0.0);
            streamed.to(10_000);
            streamed.setup.to(arrives);
            streamed.to(60_000);
            let lost = streamed.setup.handle.readings.missing.get().lost;
            (streamed.setup.out, lost)
        };
        let mut whole = memory(playing(0, 0.0), rate, 0.0);
        whole.to(60_000);
        let (never, _) = late(60_000);
        let changed = never[0].iter().zip(&whole.out[0]).position(|(a, b)| a != b);
        // The fade's first frame is the song's own.
        let fade = changed.unwrap() - 1;
        // Before the frames of the fade are composed.
        let (in_time, _) = late(fade - 100);
        // The frames composed by then are the loaded clip's, sample for sample.
        same_up_to(&in_time, &whole.out, fade);
        for arrives in [fade - 64, fade - 63, fade - 32, fade - 1, fade] {
            let (out, lost) = late(arrives);
            same(&out, &in_time);
            assert_eq!(
                lost, 0,
                "speed {rate}, arriving at {arrives}, fade at {fade}"
            );
        }
        let (_, lost) = late(fade + 1);
        assert!(lost > 0, "speed {rate}");
    }
}

#[test]
fn a_streamed_value_is_checked_first_and_set_later() {
    let mut streamed = Streaming::new(playing(0, 0.0), 1.0, 0.25);
    let applied = streamed.setup.handle.running().generation;
    let value = |rate| ClipValue::streamed(layout(), Beat::ZERO).with_map(speed(rate));
    let checked = streamed.setup.handle.check(value(2.0)).unwrap();
    streamed.to(512);
    let before = streamed.setup.handle.running().generation;
    assert_ne!(before, applied);
    let set = streamed.setup.handle.set_checked(checked);
    streamed.to(1_024);
    assert_eq!(streamed.setup.handle.running().generation, set);
    let too_fast = streamed.setup.handle.check(value(5.0));
    assert!(matches!(too_fast, Err(ClipError::Speed { .. })));
}

#[test]
fn a_streamed_fork_plays_the_value_that_is_set() {
    let mut first = Streaming::new(playing(0, 0.0), 2.0, 0.0);
    let transport = Publisher::new(playing(0, 0.0));
    let fork = first.setup.handle.fork(&transport);
    let (mut node, handle, feeder) = fork.unwrap();
    let setup = ClipTestSetup::over(&mut node, handle, transport);
    let mut second = Streaming { setup, feeder };
    first.to(4_096);
    second.to(4_096);
    same(&first.setup.out, &second.setup.out);
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -std::f64::consts::TAU / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (angle * k as f64).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (r, i) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - r, im[a] - i);
                re[a] += r;
                im[a] += i;
            }
        }
        len *= 2;
    }
}

const WINDOW_F: usize = 4096;

fn magnitudes(out: &[f64]) -> Vec<f64> {
    let mut re: Vec<f64> = out[..WINDOW_F]
        .iter()
        .enumerate()
        .map(|(n, x)| x * (0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / WINDOW_F as f64).cos()))
        .collect();
    let mut im = vec![0.0; WINDOW_F];
    fft(&mut re, &mut im);
    (0..WINDOW_F / 2).map(|k| re[k].hypot(im[k])).collect()
}

/// Mean and worst spectral distance, and the ratio of the levels, over windows from `from`.
fn distance(a: &[f64], b: &[f64], from: usize) -> (f64, f64, f64) {
    let (mut sum, mut worst, mut count) = (0.0, 0.0f64, 0);
    let (mut ea, mut eb) = (0.0, 0.0);
    for at in (from..a.len().min(b.len()) - WINDOW_F).step_by(1000) {
        let (x, y) = (magnitudes(&a[at..]), magnitudes(&b[at..]));
        let d = x.iter().zip(&y).map(|(p, q)| (p - q).abs()).sum::<f64>()
            / y.iter().sum::<f64>().max(1e-9);
        sum += d;
        worst = worst.max(d);
        count += 1;
        ea += a[at..at + 1000].iter().map(|x| x * x).sum::<f64>();
        eb += b[at..at + 1000].iter().map(|x| x * x).sum::<f64>();
    }
    (sum / count as f64, worst, (ea / eb.max(1e-12)).sqrt())
}

/// The furthest the level of `a` is from that of `b`, in decibels, over windows of 5 ms from
/// `from`: a dip or a hole too short to move a mean.
fn level_distance(a: &[f64], b: &[f64], from: usize) -> f64 {
    // 5 ms at 48 kHz, and a level 60 dB down under which two windows are as quiet.
    let (window, floor) = (240, 1e-3f64);
    let level = |x: &[f64]| (x.iter().map(|x| x * x).sum::<f64>() / x.len() as f64).sqrt() + floor;
    (from..a.len().min(b.len()) - window)
        .step_by(window / 2)
        .map(|at| (20.0 * (level(&a[at..at + window]) / level(&b[at..at + window])).log10()).abs())
        .fold(0.0, f64::max)
}

/// The furthest a partial of `hertz` of `a` is from that of `b`, in decibels, over windows of
/// 200 ms from `from`.
fn partial_distance(a: &[f64], b: &[f64], from: usize, hertz: f64) -> f64 {
    let window = 9_600;
    let partial = |x: &[f64]| {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, x) in x.iter().enumerate() {
            let turn = n as f64 / window as f64;
            let shaped = x * (0.5 - 0.5 * (std::f64::consts::TAU * turn).cos());
            let (sin, cos) = (std::f64::consts::TAU * hertz * n as f64 / 48_000.0).sin_cos();
            (re, im) = (re + shaped * cos, im + shaped * sin);
        }
        re.hypot(im)
    };
    (from..a.len().min(b.len()) - window)
        .step_by(window / 4)
        .map(|at| {
            (20.0 * (partial(&a[at..at + window]) / partial(&b[at..at + window])).log10()).abs()
        })
        .fold(0.0, f64::max)
}

/// How far the phase between the two channels of `a` is from that of `b`, in radians: the mean over
/// the windows from `from` and their bins, each bin weighted by its energy in `b`.
fn channel_phase_distance(a: &[Vec<f64>], b: &[Vec<f64>], from: usize) -> f64 {
    let bins = |out: &[f64]| {
        let mut re: Vec<f64> = out[..WINDOW_F]
            .iter()
            .enumerate()
            .map(|(n, x)| {
                x * (0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / WINDOW_F as f64).cos())
            })
            .collect();
        let mut im = vec![0.0; WINDOW_F];
        fft(&mut re, &mut im);
        (re, im)
    };
    // The first channel times the conjugate of the second: its angle is their phase difference.
    let cross = |o: &[Vec<f64>], at: usize| {
        let ((a, b), (c, d)) = (bins(&o[0][at..]), bins(&o[1][at..]));
        (0..WINDOW_F / 2)
            .map(|k| (a[k] * c[k] + b[k] * d[k], b[k] * c[k] - a[k] * d[k]))
            .collect::<Vec<_>>()
    };
    let (mut sum, mut weight) = (0.0, 0.0);
    for at in (from..a[0].len().min(b[0].len()) - WINDOW_F).step_by(1000) {
        for ((r, i), (p, q)) in cross(a, at).into_iter().zip(cross(b, at)) {
            let energy = p.hypot(q);
            sum += energy * (i * p - r * q).atan2(r * p + i * q).abs();
            weight += energy;
        }
    }
    sum / weight
}

/// Over each burst of `b`, the share of the energy of 2048 frames about its peak that lies within
/// 128 of it: the mean and the least, of the same places in `a`.
fn sharpness(a: &[f64], b: &[f64], from: usize, apart: usize) -> (f64, f64) {
    let (mut sum, mut least, mut count) = (0.0, f64::MAX, 0);
    let mut at = from;
    while at + apart + 2048 < a.len().min(b.len()) {
        let peak = |x: &[f64], lo: usize, hi: usize| {
            (lo..hi)
                .max_by(|&i, &j| x[i].abs().total_cmp(&x[j].abs()))
                .unwrap()
        };
        let p = peak(b, at + 1024, at + apart + 1024);
        let q = peak(a, p - 512, p + 512);
        let energy = |r: usize| a[q - r..q + r].iter().map(|x| x * x).sum::<f64>();
        let share = energy(128) / energy(1024);
        sum += share;
        least = least.min(share);
        count += 1;
        at += apart;
    }
    (sum / count as f64, least)
}

fn memory_of(
    audio: Arc<AudioBuf<f32>>,
    at: Transport,
    rate: f64,
    start: f64,
) -> ClipTestSetup<f32, ClipHandle> {
    let transport = Publisher::new(at);
    let (mut node, handle) = memory_clip(ChannelMap::STEREO, &transport, Built::Kept(settings()));
    let value =
        ClipValue::new(ClipAudio::Float(audio), layout(), Beat::new(start)).with_map(speed(rate));
    handle.set(value).unwrap();
    ClipTestSetup::over(&mut node, handle, transport)
}

/// A name, and the sample of a frame and channel.
type Signal = (&'static str, fn(usize, usize) -> f32);

/// A kept pitch that was late plays on with other phases than one that never was, which sounds
/// the same. Past the frames counted, measured against the clip in memory:
///
/// * the mean and the worst distance of the spectra, and the phase between the channels, are at
///   most 1.25 times what they are between two clips in memory whose vocoders began on other
///   frames, or a small floor where that is next to nothing;
/// * the partials of a chord are within 0.05 dB, and its spectra within 0.002 in every window;
/// * the level is within 0.5 % over all, and within 3 dB in every 5 ms, but for bursts;
/// * each burst is no less sharp than between those two clips in memory, but for 0.01 of its
///   energy.
#[test]
fn after_late_pages_a_kept_pitch_sounds_as_it_would_have() {
    let signals: [Signal; 4] = [
        ("noise", |n, c| {
            let mixed = (((n * 2 + c) as u32) ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
            let noise = f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5;
            (0.3 * (n as f64 * 0.098).sin() + 0.25 * noise) as f32
        }),
        ("chord", |n, _| {
            let t = n as f64 * std::f64::consts::TAU / 48_000.0;
            (0.2 * ((t * 220.0).sin()
                + (t * 277.18).sin()
                + (t * 329.63).sin()
                + (t * 1318.5).sin())) as f32
        }),
        ("bursts", |n, _| {
            let t = n % 12_000;
            let quiet = 0.02 * (n as f64 * 0.05).sin();
            let mixed = (n as u32 ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
            let noise = f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5;
            (quiet
                + if t < 200 {
                    1.6 * noise * (1.0 - t as f64 / 200.0)
                } else {
                    0.0
                }) as f32
        }),
        ("stereo", |n, c| {
            let t = n as f64 * std::f64::consts::TAU / 48_000.0;
            let own = if c == 0 {
                (t * 523.0).sin()
            } else {
                (t * 659.0).sin()
            };
            (0.3 * (t * 196.0).sin() + 0.2 * own) as f32
        }),
    ];
    for (name, signal) in signals {
        for rate in [0.5, 1.25] {
            let take = audio(FRAMES, 2, signal);
            let mut late = Streaming::over(take.clone(), playing(0, 0.0), rate, 0.0);
            late.to(20_032);
            while late.setup.frame() < 40_000 {
                late.setup.block(64);
            }
            let mut counted_to = 0;
            let mut lost = 0;
            while late.setup.frame() < 160_000 {
                load(&mut late.feeder);
                late.setup.block(64);
                let now = late.setup.handle.readings.missing.get().lost;
                if now != lost {
                    (lost, counted_to) = (now, late.setup.frame());
                }
            }
            let mut whole = memory_of(take.clone(), playing(0, 0.0), rate, 0.0);
            whole.to(160_000);
            let from = counted_to + 64;
            let channels = 2;
            let late_d: Vec<_> = (0..channels)
                .map(|c| distance(&late.setup.out[c], &whole.out[c], from))
                .collect();
            // The samples differ, or nothing would be compared.
            let apart = late.setup.out[0][from..]
                .iter()
                .zip(&whole.out[0][from..])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            let mut yard = vec![(0.0f64, 0.0f64, 1.0f64); channels];
            let mut yard_phase = 0.0f64;
            let mut yard_sharp = (f64::MAX, f64::MAX);
            for d in [96usize, 331, 1_003] {
                let mut other = memory_of(take.clone(), playing(0, 0.0), rate, d as f64 / 24_000.0);
                other.to(160_000 + d);
                for c in 0..channels {
                    let r = distance(&other.out[c][d..], &whole.out[c], from);
                    yard[c] = (
                        yard[c].0.max(r.0),
                        yard[c].1.max(r.1),
                        if (r.2 - 1.0).abs() > (yard[c].2 - 1.0).abs() {
                            r.2
                        } else {
                            yard[c].2
                        },
                    );
                }
                let from_d: Vec<_> = other.out.iter().map(|o| o[d..].to_vec()).collect();
                yard_phase = yard_phase.max(channel_phase_distance(&from_d, &whole.out, from));
                if name == "bursts" {
                    let s = sharpness(
                        &other.out[0][d..],
                        &whole.out[0],
                        from,
                        (12_000.0 / rate) as usize,
                    );
                    yard_sharp = (yard_sharp.0.min(s.0), yard_sharp.1.min(s.1));
                }
            }
            let what = format!("{name} at {rate}, counted to {counted_to}");
            assert!(lost > 0, "{what}");
            println!("{what}: samples {apart} apart");
            // The worst window, and short ones, for what is too short to move a mean.
            for c in 0..channels {
                let (late, whole) = (&late.setup.out[c], &whole.out[c]);
                let (_, worst, _) = late_d[c];
                if name == "chord" {
                    // Its partials stand still, so the loaded clip's own are the yardstick.
                    assert!(worst <= 0.002, "{what}, channel {c}: worst window {worst}");
                    for hertz in [220.0, 277.18, 329.63, 1_318.5] {
                        let apart = partial_distance(late, whole, from, hertz);
                        assert!(
                            apart <= 0.05,
                            "{what}, channel {c}: {apart} dB at {hertz} Hz"
                        );
                    }
                } else {
                    assert!(
                        worst <= (yard[c].1 * 1.25).max(0.005),
                        "{what}, channel {c}: worst window {worst} against {}",
                        yard[c].1
                    );
                }
                // A burst moved by a few frames is far off in a window of 5 ms: how sharp the
                // bursts are is what is asked of them, below.
                if name != "bursts" {
                    let level = level_distance(late, whole, from);
                    assert!(level <= 3.0, "{what}, channel {c}: {level} dB in 5 ms");
                }
            }
            let phase = channel_phase_distance(&late.setup.out, &whole.out, from);
            println!("{what}: phase between the channels {phase} against {yard_phase}");
            assert!(
                phase <= (yard_phase * 1.25).max(0.01),
                "{what}: phase between the channels {phase} against {yard_phase}"
            );
            for c in 0..channels {
                let (mean, _, level) = late_d[c];
                println!(
                    "{what}, channel {c}: {mean} against {}, level {level}",
                    yard[c].0
                );
                assert!(
                    mean <= (yard[c].0 * 1.25).max(0.005),
                    "{what}, channel {c}: {mean} against {}",
                    yard[c].0
                );
                assert!(
                    (level - 1.0).abs() < 0.005,
                    "{what}, channel {c}: level {level}"
                );
            }
            // The two channels against each other: their sum's level.
            let sum = |o: &[Vec<f64>]| {
                o[0].iter()
                    .zip(&o[1])
                    .map(|(a, b)| a + b)
                    .collect::<Vec<f64>>()
            };
            let (_, _, level) = distance(&sum(&late.setup.out), &sum(&whole.out), from);
            assert!(
                (level - 1.0).abs() < 0.005,
                "{what}: level of the sum {level}"
            );
            if name == "bursts" {
                let late = sharpness(
                    &late.setup.out[0],
                    &whole.out[0],
                    from,
                    (12_000.0 / rate) as usize,
                );
                println!("{what}: sharpness {late:?} against {yard_sharp:?}");
                assert!(
                    late.0 > yard_sharp.0 - 0.01 && late.1 > yard_sharp.1 - 0.01,
                    "{what}: {late:?} against {yard_sharp:?}"
                );
            }
        }
    }
}

/// A seek whose pages come late counts the same frames as changed, by any block size.
#[test]
fn the_count_of_late_pages_is_the_same_by_any_block() {
    let run = |piece: usize| {
        let mut streamed = Streaming::new(playing(0, 0.0), 1.0, 0.0);
        let to = |streamed: &mut Streaming, end: usize, piece: usize| {
            while streamed.setup.frame() < end {
                let frame = streamed.setup.frame();
                // The pages are sent at the same frames whatever the blocks are.
                if frame.is_multiple_of(512) {
                    load(&mut streamed.feeder);
                }
                let len = piece.min(512 - frame % 512).min(end - frame);
                streamed.setup.block(len);
            }
        };
        to(&mut streamed, 7_240, 64);
        streamed.setup.seek(0.5);
        to(&mut streamed, 15_000, piece);
        let lost = streamed.setup.handle.readings.missing.get().lost;
        (lost, std::mem::take(&mut streamed.setup.out))
    };
    let (lost, out) = run(512);
    assert!(lost > 0);
    for piece in [1, 7, 64, 100] {
        let (cut, cut_out) = run(piece);
        assert_eq!(cut, lost, "blocks of {piece}");
        assert_eq!(cut_out, out, "blocks of {piece}");
    }
}
