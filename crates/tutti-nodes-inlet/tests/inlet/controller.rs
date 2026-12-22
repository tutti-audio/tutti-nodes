//! The fill controller against the closed forms of its model, and the range-checked types.
//!
//! The producer is a count of frames written per block, so no test reads a clock.

use crate::support::RATE;
use tutti_nodes_inlet::{ClockRatio, FillController, LoopBandwidth};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
use tutti_units::{Hz, Samples};

const BLOCK: usize = 512;
const TARGET: usize = 512;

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

/// A producer `d` fast from a fill at target: the loop's error is `e(t) = d t e^(-w t)` and
/// its ratio `1 + d (1 - (1 - w t) e^(-w t))`, `t` in frames. The fill is whole frames, so
/// it differs from `e` by under 1 and the ratio by under `kp = 2 w` for the proportional term
/// and `w` for the sum, which a frame of error moves by `w^2 B` a block over a time constant
/// `1 / (w B)` blocks; the block-step integration adds under `2 w B` of the peak
/// `d / (e w)` (0.02 frames at 50 ppm). The fill never leaves the ring (0, 1024), and after
/// `8 / w` (25 s at the default) it is within a frame of the target and the ratio within
/// `kp + w` of `1 + d`. The drifts are inside the band even at the ratio's overshoot (880 ppm).
#[test]
fn the_fill_and_the_ratio_follow_the_critically_damped_response() {
    let w = natural_frequency(LoopBandwidth::DEFAULT.to_hz());
    for drift in [50e-6, -50e-6, 800e-6, -800e-6] {
        let mut c = FillController::new(Samples::new(TARGET), RATE);
        let trace = simulate(&mut c, drift, 8000, BLOCK);
        let peak = drift.abs() / (std::f64::consts::E * w);
        let converged = (8.0 / w / BLOCK as f64).ceil() as usize;
        for (k, &(fill, ratio)) in trace.iter().enumerate() {
            let t = (k * BLOCK) as f64;
            let decay = (-w * t).exp();
            let error = drift * t * decay;
            let want = 1.0 + drift * (1.0 - (1.0 - w * t) * decay);
            let got = fill as f64 - TARGET as f64;
            assert!(
                (got - error).abs() <= 1.0 + 2.0 * w * BLOCK as f64 * peak,
                "drift {drift}, block {k}: error {got} vs {error}"
            );
            assert!(
                (ratio - want).abs() <= 3.0 * w + 2.0 * w * BLOCK as f64 * drift.abs(),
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

/// The peak error is `d / (e w)` frames and the time to it `1 / w`, so a bandwidth a tenth as
/// wide has a peak ten times as high: the default's 2.8 frames at 50 ppm, 28 frames at
/// 0.005 Hz (the larger errors dwarf the frame of quantisation).
#[test]
fn the_peak_error_is_the_drift_over_e_times_the_bandwidth() {
    let drift = 50e-6;
    for bandwidth in [0.005, 0.05, 0.5] {
        let bandwidth = LoopBandwidth::new(Hz::new(bandwidth)).unwrap();
        let mut c = FillController::new(Samples::new(TARGET), RATE).with_bandwidth(bandwidth);
        let w = natural_frequency(bandwidth.to_hz());
        let trace = simulate(&mut c, drift, (6.0 / w / BLOCK as f64) as usize, BLOCK);
        let (at, top) = trace
            .iter()
            .enumerate()
            .map(|(k, t)| (k, t.0 as f64 - TARGET as f64))
            .fold((0, f64::MIN), |m, x| if x.1 > m.1 { x } else { m });
        let peak = drift / (std::f64::consts::E * w);
        assert!(
            (top - peak).abs() <= 1.0 + 0.02 * peak,
            "{bandwidth:?}: peak {top} vs {peak}"
        );
        let when = at as f64 * BLOCK as f64 * w;
        assert!(
            (when - 1.0).abs() <= 0.1 + 2.0 / peak,
            "{bandwidth:?}: at {when} time constants"
        );
    }
}

/// An error that no ratio in the band can undo holds the ratio at the end of the band and the
/// sum at the band's width (0.001), so a fill that then falls to 50 under the target reads the
/// closed form `1 + 0.001 - 2 w 50 - w^2 B 50` (proportional term and one block's integration),
/// not the end of the band a sum grown to 0.9 by 2000 blocks would hold. A fill on target with
/// nothing learned is exactly unity.
#[test]
fn the_ratio_stays_inside_the_band_and_does_not_wind_up() {
    let block = Samples::new(BLOCK);
    let w = natural_frequency(LoopBandwidth::DEFAULT.to_hz());
    let mut c = FillController::new(Samples::new(TARGET), RATE);
    assert_eq!(c.observe(Samples::new(TARGET), block), ClockRatio::UNITY);
    for _ in 0..2000 {
        assert_eq!(c.observe(Samples::new(1_000_000), block), ClockRatio::MAX);
    }
    let back = c.observe(Samples::new(TARGET - 50), block).get();
    let want = ClockRatio::MAX.get() - 2.0 * w * 50.0 - w * w * BLOCK as f64 * 50.0;
    assert!((back - want).abs() < 1e-12, "{back} vs {want}");
    let mut low = FillController::new(Samples::new(1_000_000), RATE);
    for _ in 0..2000 {
        assert_eq!(low.observe(Samples::new(0), block), ClockRatio::MIN);
    }
    let back = low.observe(Samples::new(1_000_000 + 50), block).get();
    let want = ClockRatio::MIN.get() + 2.0 * w * 50.0 + w * w * BLOCK as f64 * 50.0;
    assert!((back - want).abs() < 1e-12, "{back} vs {want}");
    c.reset();
    assert_eq!(c.observe(Samples::new(TARGET), block), ClockRatio::UNITY);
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
    let mut c = FillController::new(Samples::new(TARGET), RATE).with_bandwidth(LoopBandwidth::MAX);
    let trace = simulate(&mut c, 50e-6, 400, 48_000);
    for &(fill, ratio) in &trace[300..] {
        assert!((fill as f64 - TARGET as f64).abs() <= 1.0, "{fill}");
        assert!(
            (ratio - 1.00005).abs() <= 2.0 * 0.25 / 48_000.0 * 2.0,
            "{ratio}"
        );
    }
}
