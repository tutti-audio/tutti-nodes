//! Measuring a gain: what the test binaries of the filters all use.

use std::f64::consts::TAU;

/// Panics unless `got` is within `bound` of `want`.
pub(crate) fn near(got: f64, want: f64, bound: f64, what: &str) {
    assert!(
        (got - want).abs() <= bound,
        "{what}: got {got}, want {want} within {bound}"
    );
}

/// The amplitude of the sinusoid of `cycles` per frame in the last `window` samples of `signal`
/// (a sine from frame 0 of the script), by correlation with a sine and a cosine of it. `window`
/// holds a whole number of its cycles, which makes the estimate exact for a sinusoid.
pub(crate) fn amplitude(signal: &[f64], cycles: f64, window: usize) -> f64 {
    let first = signal.len() - window;
    let (mut s, mut c) = (0.0, 0.0);
    for (n, y) in signal[first..].iter().enumerate() {
        let phase = TAU * cycles * (first + n) as f64;
        s += y * phase.sin();
        c += y * phase.cos();
    }
    2.0 * s.hypot(c) / window as f64
}
