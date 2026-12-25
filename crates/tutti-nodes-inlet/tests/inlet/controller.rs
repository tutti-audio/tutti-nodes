//! The fill controller against the closed forms of its model, and the range-checked types.
//!
//! The producer is a count of frames written per block, so no test reads a clock.

use crate::support::{PEAK, RATE, response};
use tutti_nodes_inlet::{ClockRatio, FillController, LoopBandwidth};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
use tutti_units::{Hz, Samples};

const BLOCK: usize = 512;
const TARGET: usize = 512;

/// A controller that keeps `target` frames from its first block.
fn holding(target: usize) -> FillController {
    let mut controller = FillController::new(RATE);
    controller.hold(Samples::new(target));
    controller
}

/// `w` for a bandwidth at 48 kHz, radians per frame.
fn natural_frequency(bandwidth: Hz) -> f64 {
    std::f64::consts::TAU * bandwidth.get() / RATE.get()
}

/// A producer `drift` fast (it writes `1 + drift` frames per output frame) against a
/// controller, block by block. The fill is the whole frames the producer has written less
/// the whole frames the reader has popped, starting at the target. Returns `(fill, ratio)`
/// per block: the fill the controller saw and the ratio it answered with.
fn simulate(
    controller: &mut FillController,
    drift: f64,
    blocks: usize,
    block: usize,
) -> Vec<(usize, f64)> {
    let (mut written, mut read) = (0.0f64, 0.0f64);
    (0..blocks)
        .map(|_| {
            let fill = TARGET as f64 + written.floor() - read.floor();
            let fill = fill as usize;
            let ratio = controller
                .observe(Samples::new(fill), Samples::new(block))
                .get();
            written += (1.0 + drift) * block as f64;
            read += ratio * block as f64;
            (fill, ratio)
        })
        .collect()
}

/// A producer `d` fast from a fill at target: the loop's error and ratio are the model's
/// ([`response`]). The fill is whole frames, so it differs from the model by under 1 and the ratio
/// by under `kp = 2 w` for the proportional term and `w` for the sum, which a frame of error moves
/// by `w^2 B` a block over a time constant `1 / (w B)` blocks; the block-step integration and the
/// low-pass stepped once a block add under `10 w B` of the peak. The fill never leaves the ring
/// (0, 1024), and after `8 / w` (25 s at the default) it is within a frame of the target and the
/// ratio within `kp + w` of `1 + d`. The drifts are inside the band even at the ratio's overshoot
/// (810 ppm).
#[test]
fn the_fill_and_the_ratio_follow_the_models_response() {
    let w = natural_frequency(LoopBandwidth::DEFAULT.get());
    for drift in [50e-6, -50e-6, 800e-6, -800e-6] {
        let mut c = holding(TARGET);
        let trace = simulate(&mut c, drift, 8000, BLOCK);
        let peak = drift.abs() * PEAK.0 / w;
        let converged = (8.0 / w / BLOCK as f64).ceil() as usize;
        for (k, &(fill, ratio)) in trace.iter().enumerate() {
            let t = (k * BLOCK) as f64;
            let (error, reached) = response(w * t);
            let (error, want) = (error * drift / w, 1.0 + drift * reached);
            let got = fill as f64 - TARGET as f64;
            assert!(
                (got - error).abs() <= 1.0 + 10.0 * w * BLOCK as f64 * peak,
                "drift {drift}, block {k}: error {got} vs {error}"
            );
            assert!(
                (ratio - want).abs() <= 3.0 * w + 10.0 * w * BLOCK as f64 * drift.abs(),
                "drift {drift}, block {k}: ratio {ratio} vs {want}"
            );
            if k >= converged {
                assert!(got.abs() < 1.0 + 1e-9, "drift {drift}, block {k}: {got}");
                assert!(
                    (ratio - (1.0 + drift)).abs() <= 3.0 * w,
                    "drift {drift}, block {k}"
                );
            }
        }
    }
}

/// The peak error is `0.452 d / w` frames and the time to it `0.82 / w`, so a bandwidth a tenth
/// as wide has a peak ten times as high: the default's 3.5 frames at 50 ppm, 35 frames at
/// 0.005 Hz (the larger errors dwarf the frame of quantisation).
#[test]
fn the_peak_error_is_the_drift_over_the_bandwidth_times_the_models_figure() {
    let drift = 50e-6;
    for bandwidth in [0.005, 0.05, 0.5] {
        let bandwidth = LoopBandwidth::new(Hz::new(bandwidth)).unwrap();
        let mut c = holding(TARGET).with_bandwidth(bandwidth);
        let w = natural_frequency(bandwidth.get());
        let trace = simulate(&mut c, drift, (6.0 / w / BLOCK as f64) as usize, BLOCK);
        let (at, top) = trace
            .iter()
            .enumerate()
            .map(|(k, t)| (k, t.0 as f64 - TARGET as f64))
            .fold((0, f64::MIN), |m, x| if x.1 > m.1 { x } else { m });
        let peak = drift * PEAK.0 / w;
        assert!(
            (top - peak).abs() <= 1.0 + 0.02 * peak,
            "{bandwidth:?}: peak {top} vs {peak}"
        );
        let when = at as f64 * BLOCK as f64 * w;
        assert!(
            (when - PEAK.1).abs() <= 0.1 + 2.0 / peak,
            "{bandwidth:?}: at {when} time constants"
        );
    }
}

/// An error that no ratio in the band can undo holds the ratio at the end of the band and the
/// sum at the band's width (0.001). Once the low-pass has forgotten that error (a fill on target
/// for a time) a fill 50 under the target reads, `n` blocks later, the closed form
/// `1 + 0.001 - 2 w 50 - w^2 B 50 (n - 2 (1 - a) / a)`: the proportional term, and `n` blocks
/// of integration less the delay of the two poles, each moving by `a = 1 - e^(-10 w B)` a block.
/// A sum grown to 0.9 by 2000 blocks would read the end of the band instead. A fill on target
/// with nothing learned is exactly unity.
#[test]
fn the_ratio_stays_inside_the_band_and_does_not_wind_up() {
    let block = Samples::new(BLOCK);
    let w = natural_frequency(LoopBandwidth::DEFAULT.get());
    let a = 1.0 - (-10.0 * w * BLOCK as f64).exp();
    let n = 1000;
    let moved = 2.0 * w * 50.0 + w * w * BLOCK as f64 * 50.0 * (f64::from(n) - 2.0 * (1.0 - a) / a);
    let run = |c: &mut FillController, fill: usize, blocks: i32| {
        (0..blocks).fold(ClockRatio::UNITY, |_, _| {
            c.observe(Samples::new(fill), block)
        })
    };
    let target = 1_000_000;
    for (far, band, side) in [
        (2 * target, ClockRatio::MAX, -1.0),
        (0, ClockRatio::MIN, 1.0),
    ] {
        let mut c = holding(target);
        assert_eq!(run(&mut c, target, 1), ClockRatio::UNITY);
        assert_eq!(run(&mut c, far, 2000), band);
        let kept = run(&mut c, target, 2000).get();
        assert!((kept - band.get()).abs() < 1e-12, "{kept}");
        let fill = if side < 0.0 { target - 50 } else { target + 50 };
        let back = run(&mut c, fill, n).get();
        let want = band.get() + side * moved;
        assert!((back - want).abs() < 1e-9, "{back} vs {want}");
        c.reset();
        assert_eq!(run(&mut c, target, 1), ClockRatio::UNITY);
        assert_eq!(c.set_point(), None);
    }
}

/// A new controller takes its set point from the first second it observes: the mean fill, each
/// fill weighted by its block, so a fill of 1000 frames for blocks of 256 and of 2000 for blocks
/// of 768 give 1750. The ratio is unity until then and does not jump when the loop closes, on an
/// error of nothing.
#[test]
fn the_set_point_is_the_mean_fill_of_the_first_second() {
    let mut c = FillController::new(RATE);
    let mut frames = 0;
    while c.set_point().is_none() {
        for (fill, block) in [(1000, 256), (2000, 768)] {
            let ratio = c.observe(Samples::new(fill), Samples::new(block));
            assert_eq!(ratio, ClockRatio::UNITY);
            frames += block;
        }
    }
    // 47 pairs are the first whole count of them over 48 000 frames.
    assert_eq!(frames, 47 * 1024);
    assert_eq!(c.set_point(), Some(Samples::new(1750)));
    let at = |c: &mut FillController, fill| c.observe(Samples::new(fill), Samples::new(256));
    assert_eq!(at(&mut c, 1750), ClockRatio::UNITY);
    assert!(at(&mut c, 1800) > ClockRatio::UNITY);
}

/// A restart reads the next second at the ratio the loop learned and takes a new set point from
/// it, and `hold` gives one at once.
#[test]
fn a_restart_keeps_what_was_learned_and_takes_a_new_set_point() {
    let mut c = holding(TARGET);
    let block = Samples::new(BLOCK);
    // A fill 100 over the set point for a second teaches the loop a faster producer.
    for _ in 0..100 {
        let _ = c.observe(Samples::new(TARGET + 100), block);
    }
    c.restart();
    assert_eq!(c.set_point(), None);
    let learned = c.observe(Samples::new(3000), block);
    assert!(learned.to_ppm() > 1.0, "{learned:?}");
    while c.set_point().is_none() {
        assert_eq!(c.observe(Samples::new(3000), block), learned);
    }
    assert_eq!(c.set_point(), Some(Samples::new(3000)));
    assert_eq!(c.observe(Samples::new(3000), block), learned);
    c.hold(Samples::new(TARGET));
    assert_eq!(c.set_point(), Some(Samples::new(TARGET)));
}

/// A bandwidth is `0.001..=1` Hz, refusing NaN and everything outside it.
#[test]
fn the_bandwidth_is_range_checked() {
    check_range_contract(&RangeContract {
        new: LoopBandwidth::new,
        get: Hz::from,
        valid: &[Hz::new(0.001), Hz::new(0.05), Hz::new(1.0)],
        invalid: &[
            Hz::new(0.000_999),
            Hz::new(1.001),
            Hz::ZERO,
            Hz::new(-0.05),
            Hz::new(f64::NAN),
            Hz::new(f64::INFINITY),
        ],
    });
}

/// A ratio is `0.999..=1.001`, 1000 ppm either way, refusing NaN and everything outside it.
#[test]
fn the_ratio_is_range_checked_to_1000_ppm() {
    check_range_contract(&RangeContract {
        new: ClockRatio::new,
        get: f64::from,
        valid: &[0.999, 1.0, 1.0005, 1.001],
        invalid: &[0.998_999, 1.001_001, 0.0, -1.0, f64::NAN, f64::INFINITY],
    });
    assert!((ClockRatio::new(1.00005).unwrap().to_ppm() - 50.0).abs() < 1e-6);
}

/// A block longer than a quarter of the loop's time constant would make the discrete loop
/// ring or diverge; `w B` is kept to a quarter, so a 1 Hz loop fed 1 s blocks still converges
/// to within a frame of the target (200 blocks, the loop at `w = 0.25 / B`).
#[test]
fn a_long_block_does_not_destabilise_the_loop() {
    let mut c = holding(TARGET).with_bandwidth(LoopBandwidth::MAX);
    let trace = simulate(&mut c, 50e-6, 400, 48_000);
    for &(fill, ratio) in &trace[300..] {
        assert!((fill as f64 - TARGET as f64).abs() <= 1.0, "{fill}");
        assert!(
            (ratio - 1.00005).abs() <= 2.0 * 0.25 / 48_000.0 * 2.0,
            "{ratio}"
        );
    }
}

/// The ratio's swing, peak to peak in ppm, over the last 50 of 150 seconds: a producer `drift`
/// fast that pushes `push` frames whenever it has made them, read in blocks of 64 at the default
/// bandwidth. The fill starts on its target.
fn swing(push: usize, drift: f64) -> f64 {
    const READ: usize = 64;
    const GOAL: usize = 4096;
    let mut c = holding(GOAL);
    let (mut read, mut low, mut high) = (0.0f64, f64::MAX, f64::MIN);
    let blocks = 150 * 48_000 / READ;
    for k in 0..blocks {
        let made = (k * READ) as f64 * (1.0 + drift);
        let pushed = GOAL + push * (made / push as f64) as usize;
        let fill = pushed - read as usize;
        let ratio = c.observe(Samples::new(fill), Samples::new(READ));
        read += ratio.get() * READ as f64;
        if k >= blocks / 3 * 2 {
            low = low.min(ratio.to_ppm());
            high = high.max(ratio.to_ppm());
        }
    }
    high - low
}

/// Level with the graph, the fill steps by each push, and the low-pass keeps the ratio within
/// 10 ppm peak to peak (0.02 cent) for pushes of up to 2048 frames, where the fill read without it
/// swings the ratio by the whole band.
#[test]
fn the_ratio_hardly_moves_with_the_producers_pushes() {
    for push in [64, 128, 256, 512, 1024, 2048] {
        let ppm = swing(push, 0.0);
        assert!(ppm < 10.0, "pushes of {push}: {ppm} ppm");
    }
}

/// A producer 500 ppm off pushes in a pattern that beats against the blocks at `d / 64` cycles a
/// frame, 0.375 Hz, a sawtooth of a block in the fill that is slower than the low-pass: the ratio
/// swings by up to 470 ppm whatever the push, which adds at most 20 ppm to what pushes of a block
/// do.
#[test]
fn a_drifting_producer_leaves_only_the_beat_of_pushes_and_blocks() {
    for drift in [500e-6, -500e-6] {
        let beat = swing(64, drift);
        assert!((400.0..500.0).contains(&beat), "{drift}: {beat} ppm");
        for push in [128, 256, 512, 1024, 2048] {
            let ppm = swing(push, drift);
            assert!(
                (ppm - beat).abs() < 20.0,
                "{drift}, pushes of {push}: {ppm} ppm against {beat}"
            );
        }
    }
}
