//! The following inlet against analytic figures: the fill the loop holds and the ratio it converges
//! at for a drifting producer, the delay at equal rates, a sine's frequency, the losses of a dry
//! ring and the allocation of a block.
//!
//! A producer's clock is a count of frames pushed per block, so no test reads a clock.

use crate::support::{RATE, Rig, mono, ramp};
use std::f64::consts::{E, TAU};
use tutti_buffers::{ChannelCount, ChannelMap, Interleaved};
use tutti_nodes_contract::tone;
use tutti_nodes_inlet::{
    ClockRatio, FollowReadings, FollowingInlet, InletWriter, LoopBandwidth, OUTPUT_DELAY,
    PushError, WidthMismatch,
};
use tutti_units::{Losses, Samples};

const BLOCK: usize = 64;
const TARGET: usize = 512;
const CAPACITY: usize = 4096;

/// A following inlet at 48 kHz over a mono ring, prepared for blocks of `BLOCK`, with the ring
/// holding `TARGET - BLOCK` frames of `signal` to start: the first block's push makes the fill the
/// target.
struct Bench {
    rig: Rig<f64>,
    writer: InletWriter<f64>,
    readings: FollowReadings,
    /// The frames the producer has written: the frame `n` of its stream is `signal(n)`.
    written: usize,
    /// The drift of the producer, `d`: it writes `1 + d` frames per graph frame.
    drift: f64,
    /// The graph frames rendered.
    rendered: usize,
    /// The frames in the ring before the first block's push.
    start: usize,
}

impl Bench {
    fn new(drift_ppm: f64, bandwidth: LoopBandwidth, signal: &dyn Fn(usize) -> f64) -> Self {
        let (node, writer, readings) = FollowingInlet::<f64>::new(
            ChannelMap::MONO,
            Samples::new(CAPACITY),
            RATE,
            Samples::new(TARGET),
        );
        let rig = Rig::new(&mut node.with_bandwidth(bandwidth), BLOCK);
        let mut bench = Self {
            rig,
            writer,
            readings,
            written: 0,
            drift: drift_ppm * 1e-6,
            rendered: 0,
            start: TARGET - BLOCK,
        };
        bench.push_to(TARGET - BLOCK, signal);
        bench
    }

    /// The frames the producer has produced by the graph frame `rendered`: the ring's start and
    /// `floor(rendered (1 + d))`.
    fn produced(&self, rendered: usize) -> usize {
        self.start + (rendered as f64 * (1.0 + self.drift)).floor() as usize
    }

    fn push_to(&mut self, total: usize, signal: &dyn Fn(usize) -> f64) -> bool {
        let frames: Vec<f64> = (self.written..total).map(signal).collect();
        let pushed = self.writer.push(mono(&frames)).is_ok();
        if pushed {
            self.written = total;
        }
        pushed
    }

    /// One block: the producer's frames up to the end of it are written, then it renders. Returns the
    /// output and whether the push was accepted.
    fn step(&mut self, signal: &dyn Fn(usize) -> f64) -> (Vec<f64>, bool) {
        self.rendered += BLOCK;
        let total = self.produced(self.rendered);
        let pushed = self.push_to(total, signal);
        (self.rig.block(BLOCK).remove(0), pushed)
    }
}

fn silence(_: usize) -> f64 {
    0.0
}

/// The loop's response, in frames and in ratio, against the model of `FillController`: a producer
/// `d` fast moves the fill off the target by `d t e^(-w t)` frames, peak `d / (e w)` at `t = 1 / w`,
/// and the ratio approaches `1 + d`. At 1 Hz (`w = 2 pi / 48000`) the loop converges within `8 / w`,
/// 61 000 frames, a thousand blocks of 64; the window is the thousand after 1500.
///
/// The fill is read in whole frames at the start of a block, after the producer's push of up to
/// `BLOCK` frames and before the resampler's read of `chunk * ratio` plus a whole frame, so it lies
/// within 4 frames of the model: a frame for the whole-frame fill, a frame each for the push and the
/// read, and one for the rounding of the ratio's dither. The mean ratio over the window is within
/// 6 ppm of `1 + d`: the dither of `2 w` (262 ppm at this bandwidth) averages out over a thousand
/// blocks to the rest.
fn follows(drift_ppm: f64) {
    let d = drift_ppm * 1e-6;
    let w = TAU / RATE.get();
    let mut bench = Bench::new(drift_ppm, LoopBandwidth::MAX, &silence);
    let peak = d.abs() / (E * w);
    let (converge, window) = (1500, 1000);
    let (mut widest, mut ratio_sum, mut fill_sum) = (0.0f64, 0.0, 0.0);
    let mut losses_after_converging = Losses::ZERO;
    for k in 0..converge + window {
        let (_, pushed) = bench.step(&silence);
        assert!(
            pushed,
            "{drift_ppm} ppm: the ring refused a push at block {k}"
        );
        let (fill, ratio) = (
            bench.readings.fill().get() as f64,
            bench.readings.ratio().get(),
        );
        let error = fill - TARGET as f64;
        // The model's error at the block, with the quantisation allowance.
        let t = (k * BLOCK) as f64;
        let model = d * t * (-w * t).exp();
        assert!(
            (error - model).abs() <= 4.0,
            "{drift_ppm} ppm, block {k}: the fill is {error} frames off the target, the model {model}"
        );
        widest = widest.max(error.abs());
        if k == converge {
            losses_after_converging = bench.readings.losses();
        }
        if k >= converge {
            ratio_sum += ratio;
            fill_sum += error;
        }
    }
    assert!(
        widest <= peak + 4.0,
        "{drift_ppm} ppm: the fill strays {widest} frames, the peak is {peak}"
    );
    let mean = ratio_sum / window as f64;
    assert!(
        (mean - (1.0 + d)).abs() < 6e-6,
        "{drift_ppm} ppm: the mean ratio is {mean}"
    );
    // Under 1% of the peak after 8 / w, within the frame the fill is read to.
    let mean_error = fill_sum / window as f64;
    assert!(
        mean_error.abs() <= 0.01 * peak + 0.5,
        "{drift_ppm} ppm: the mean fill is {mean_error} frames off the target"
    );
    assert_eq!(
        bench.readings.losses(),
        losses_after_converging,
        "{drift_ppm} ppm: frames were lost after converging"
    );
    assert_eq!(bench.readings.losses(), Losses::ZERO);
}

#[test]
fn a_producer_50_ppm_fast_is_followed_and_nothing_is_lost() {
    follows(50.0);
}

#[test]
fn a_producer_50_ppm_slow_is_followed_and_nothing_is_lost() {
    follows(-50.0);
}

#[test]
fn a_producer_800_ppm_fast_is_followed_and_nothing_is_lost() {
    follows(800.0);
}

#[test]
fn a_producer_800_ppm_slow_is_followed_and_nothing_is_lost() {
    follows(-800.0);
}

/// A producer 2% fast is beyond the band: the ratio holds at the end of it (1000 ppm), the fill grows
/// by the 1.9% the band cannot take and nothing is lost until the ring is full, when it refuses the
/// push, which the writer sees.
#[test]
fn a_producer_past_the_band_pins_the_ratio_and_fills_the_ring() {
    let mut bench = Bench::new(20_000.0, LoopBandwidth::MAX, &silence);
    let mut refused = 0;
    for _ in 0..1000 {
        refused += usize::from(!bench.step(&silence).1);
    }
    assert_eq!(bench.readings.ratio(), ClockRatio::MAX);
    assert_eq!(refused, 0, "the ring is not full yet");
    assert_eq!(bench.readings.losses(), Losses::ZERO);
    let mut fullest = 0;
    for _ in 0..3000 {
        refused += usize::from(!bench.step(&silence).1);
        fullest = fullest.max(bench.readings.fill().get());
    }
    assert!(refused > 0, "the ring never refused a push");
    assert!(fullest > CAPACITY - 2 * BLOCK, "the fill reached {fullest}");
}

/// A producer 2% slow is beyond the band: the ratio holds at the other end, the ring runs dry
/// and the missing frames are counted.
#[test]
fn a_producer_below_the_band_pins_the_ratio_and_runs_the_ring_dry() {
    let mut bench = Bench::new(-20_000.0, LoopBandwidth::MAX, &silence);
    for _ in 0..4000 {
        bench.step(&silence);
    }
    assert_eq!(bench.readings.ratio(), ClockRatio::MIN);
    assert!(bench.readings.losses().lost > 0);
    assert_eq!(bench.readings.losses(), bench.writer.losses());
}

/// At equal rates the fill stays on the target, so the ratio stays at 1 and the output is the
/// input delayed by `OUTPUT_DELAY`: a sum of sines at 440 Hz, 3 kHz and 10 kHz, each 0.3, in the
/// passband of the sinc (0.95 of Nyquist, 22.8 kHz). Each output frame is within 5e-3 of the input
/// `OUTPUT_DELAY` (31) frames before it, against 0.48 for the input a frame earlier: the passband
/// ripple of the 64-tap sinc at 10 kHz (3.8e-3 measured) and the interpolation between the 128
/// points it is tabulated at.
#[test]
fn equal_rates_give_the_input_delayed_by_the_output_delay() {
    let signal = |n: usize| {
        [440.0, 3000.0, 10_000.0]
            .iter()
            .map(|f| 0.3 * (TAU * f * n as f64 / RATE.get()).sin())
            .sum()
    };
    let mut bench = Bench::new(0.0, LoopBandwidth::DEFAULT, &signal);
    // The first block's window takes one frame more than the block; a frame more in the ring keeps
    // the fill on the target from the second block on.
    bench.start += 1;
    assert!(bench.push_to(bench.start, &signal));
    let mut out = Vec::new();
    for _ in 0..200 {
        out.extend(bench.step(&signal).0);
        // The resampler holds one frame the ring does not, so the loop sees an error of a frame
        // at most and the ratio stays within 20 ppm of unity (the first block reads a frame over target: 2 w).
        assert!(bench.readings.ratio().to_ppm().abs() < 20.0);
    }
    let delay = OUTPUT_DELAY.get();
    let worst = (2 * BLOCK..out.len())
        .map(|m| (out[m] - signal(m - delay)).abs())
        .fold(0.0, f64::max);
    assert!(worst < 5e-3, "the output is {worst} from the delayed input");
    assert_eq!(bench.readings.losses(), Losses::ZERO);
}

/// The lead the readings state is the target and the delay.
#[test]
fn the_lead_is_the_target_and_the_resamplers_delay() {
    let (_node, _writer, readings) = FollowingInlet::<f32>::new(
        ChannelMap::MONO,
        Samples::new(CAPACITY),
        RATE,
        Samples::new(TARGET),
    );
    assert_eq!(readings.lead(), Samples::new(TARGET + OUTPUT_DELAY.get()));
    assert_eq!(OUTPUT_DELAY, Samples::new(31));
}

/// The node declares no latency: the resampler's delay and the target are the lead, a reading.
#[test]
fn the_following_inlet_declares_no_latency_and_its_lead_is_the_reading() {
    let (mut node, _writer, readings) = FollowingInlet::<f32>::new(
        ChannelMap::MONO,
        Samples::new(CAPACITY),
        RATE,
        Samples::new(TARGET),
    );
    let rig = Rig::new(&mut node, BLOCK);
    assert!(rig.rig.declaration().latency().is_zero());
    assert_eq!(readings.lead(), Samples::new(TARGET) + OUTPUT_DELAY);
}

/// A 1 kHz sine of amplitude 1 in the graph's time (the producer's frame `n` is sampled at
/// `n / (1 + d)` graph frames), 50 ppm either way off: after the loop has converged the output is
/// that sine, 0.001 from amplitude 1 and within 5e-8 cycles per frame (2.4 mHz, 2.4 ppm) of 1 kHz, measured from
/// the phase moved over 4800 frames between two windows of 100 cycles.
#[test]
fn a_sine_passes_at_its_own_frequency_whichever_way_the_producer_drifts() {
    let cycles = 1000.0 / RATE.get();
    for ppm in [50.0, -50.0] {
        let d = ppm * 1e-6;
        let signal = move |n: usize| (TAU * cycles * n as f64 / (1.0 + d)).sin();
        let mut bench = Bench::new(ppm, LoopBandwidth::MAX, &signal);
        let mut out = Vec::new();
        for _ in 0..4000 {
            out.extend(bench.step(&signal).0);
        }
        let window = 4800;
        let from = out.len() - 2 * window;
        let (amplitude, early) = tone(&out, cycles, from, window);
        let (_, late) = tone(&out, cycles, from + window, window);
        assert!(
            (amplitude - 1.0).abs() < 1e-3,
            "{ppm} ppm: the amplitude is {amplitude}"
        );
        let moved = (late - early + std::f64::consts::PI).rem_euclid(TAU) - std::f64::consts::PI;
        let error = moved / (TAU * window as f64);
        assert!(
            error.abs() < 5e-8,
            "{ppm} ppm: the frequency is {error:e} cycles per frame off"
        );
    }
}

/// An empty ring at a target of 0 holds the ratio at 1, so the resampler takes `BLOCK` frames of
/// silence for each block after its first, which takes a frame or two more to fill its window, and
/// every frame it takes is counted.
#[test]
fn an_empty_ring_counts_every_frame_the_resampler_took_as_silence() {
    let (mut node, writer, readings) = FollowingInlet::<f32>::new(
        ChannelMap::MONO,
        Samples::new(CAPACITY),
        RATE,
        Samples::ZERO,
    );
    let mut rig = Rig::new(&mut node, BLOCK);
    assert_eq!(rig.block(BLOCK)[0], [0.0; BLOCK]);
    let first = readings.losses().lost;
    assert!(
        (BLOCK as u64..=BLOCK as u64 + 2).contains(&first),
        "the first block took {first} frames"
    );
    for k in 2..8 {
        rig.block(BLOCK);
        assert_eq!(
            readings.losses(),
            Losses::lost(first + ((k - 1) * BLOCK) as u64)
        );
    }
    assert_eq!(writer.losses(), readings.losses());
}

/// A ring holding 40 frames at a target of 40 reads at 1: the first block takes the 40 and counts
/// the rest of the `BLOCK` frames and the one or two its window needs.
#[test]
fn a_short_ring_counts_exactly_the_frames_it_lacked() {
    let (mut node, mut writer, readings) = FollowingInlet::<f32>::new(
        ChannelMap::MONO,
        Samples::new(CAPACITY),
        RATE,
        Samples::new(40),
    );
    let mut rig = Rig::new(&mut node, BLOCK);
    writer.push(mono(&ramp::<f32>(0, 40))).unwrap();
    rig.block(BLOCK);
    assert_eq!(readings.fill(), Samples::new(40));
    let lost = readings.losses().lost;
    assert!(
        (BLOCK as u64 - 40..=BLOCK as u64 - 40 + 2).contains(&lost),
        "the block lacked {lost} frames"
    );
}

/// A push the ring cannot hold is refused whole and the frames come back.
#[test]
fn the_writer_of_a_following_inlet_refuses_a_push_the_ring_cannot_hold() {
    let (_node, mut writer, _readings) =
        FollowingInlet::<f32>::new(ChannelMap::MONO, Samples::new(100), RATE, Samples::ZERO);
    let frames = ramp::<f32>(0, 101);
    assert!(matches!(
        writer.push(mono(&frames)),
        Err(PushError::Full(_))
    ));
}

/// A view of another width than the following inlet's is refused by name, writes nothing and
/// leaves the ring as free as it was.
#[test]
fn the_writer_of_a_following_inlet_refuses_a_push_of_the_wrong_width() {
    let (_node, mut writer, _readings) =
        FollowingInlet::<f32>::new(ChannelMap::MONO, Samples::new(100), RATE, Samples::ZERO);
    let frames = [0.0f32; 8];
    let stereo = Interleaved::new(&frames, ChannelCount::STEREO).unwrap();
    assert_eq!(
        writer.push(stereo).unwrap_err(),
        PushError::Width(WidthMismatch {
            inlet: ChannelCount::MONO,
            view: ChannelCount::STEREO,
        })
    );
    assert_eq!(writer.remaining_capacity(), Samples::new(100));
    assert_eq!(writer.losses(), Losses::ZERO);
}

/// `process` allocates and frees nothing through a drifting producer, blocks of every length, the
/// ratio moving every block and a ring that runs dry; the rig runs each call inside
/// `assert_no_alloc`.
#[test]
fn a_block_allocates_nothing_while_the_ratio_moves_and_the_ring_runs_dry() {
    let (node, mut writer, readings) = FollowingInlet::<f32>::new(
        ChannelMap::STEREO,
        Samples::new(CAPACITY),
        RATE,
        Samples::new(TARGET),
    );
    let mut rig = Rig::new(&mut node.with_bandwidth(LoopBandwidth::MAX), 512);
    let frames = vec![0.25_f32; 2 * 1000];
    writer
        .push(tutti_buffers::Interleaved::new(&frames, ChannelMap::STEREO.channels()).unwrap())
        .unwrap();
    for k in 0..300 {
        rig.run([1, 17, 64, 512, 3, 256][k % 6]);
    }
    assert!(readings.losses().lost > 0, "the ring never ran dry");
    assert!(readings.ratio() != ClockRatio::UNITY);
}

/// The longest block the cuts of [`cut`] are made of.
const LONGEST: usize = 256;

/// The first `frames` frames a following inlet at 1 Hz plays of `signal`, in blocks of `block`,
/// for a producer `drift_ppm` fast whose frames do not follow the blocks: at the block that starts
/// at the graph frame `n` it has written `TARGET + floor(n (1 + d))` of them, and one more after
/// the first block, which the resampler's first call takes over its length.
fn cut(drift_ppm: f64, block: usize, frames: usize, signal: &dyn Fn(usize) -> f64) -> Vec<f64> {
    let (node, mut writer, readings) = FollowingInlet::<f64>::new(
        ChannelMap::MONO,
        Samples::new(CAPACITY),
        RATE,
        Samples::new(TARGET),
    );
    let mut rig = Rig::new(&mut node.with_bandwidth(LoopBandwidth::MAX), LONGEST);
    let drift = drift_ppm * 1e-6;
    let mut written = 0;
    let mut played = Vec::with_capacity(frames + block);
    while played.len() < frames {
        let n = played.len();
        let total = TARGET + (n as f64 * (1.0 + drift)).floor() as usize + usize::from(n > 0);
        let new: Vec<f64> = (written..total).map(signal).collect();
        writer.push(mono(&new)).expect("the ring has room");
        written = total;
        played.extend(rig.block(block).remove(0));
    }
    assert_eq!(readings.losses(), Losses::ZERO, "blocks of {block}");
    played.truncate(frames);
    played
}

/// At equal rates the fill is the target at the start of every block, so the ratio is exactly 1 and
/// the output is the same, bit for bit, however the stream is cut.
#[test]
fn at_equal_rates_the_output_does_not_depend_on_the_cut() {
    let signal = |n: usize| (TAU * 440.0 * n as f64 / RATE.get()).sin();
    let whole = cut(0.0, LONGEST, 4_096, &signal);
    for block in [1, 7, 64] {
        assert!(
            cut(0.0, block, 4_096, &signal) == whole,
            "blocks of {block} against blocks of {LONGEST}"
        );
    }
}

/// With a drifting producer the ratio follows the fill once per block, so two cuts of one stream
/// read the ring at positions apart: within a frame of each other at every frame, the resolution
/// of the fill the loop reads (0.14 measured). The signal is a ramp, whose sample is the position
/// it was read at.
#[test]
fn a_drifting_producer_is_read_within_a_frame_at_any_cut() {
    let ramp = |n: usize| n as f64;
    // Past 8 / w, 61 000 frames, where the loop has converged.
    let frames = 1 << 16;
    for drift_ppm in [50.0, -800.0] {
        let whole = cut(drift_ppm, LONGEST, frames, &ramp);
        for block in [16, 64] {
            let other = cut(drift_ppm, block, frames, &ramp);
            let apart = whole
                .iter()
                .zip(&other)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            assert!(
                apart <= 1.0,
                "{drift_ppm} ppm, blocks of {block}: the positions are {apart} frames apart"
            );
        }
    }
}
