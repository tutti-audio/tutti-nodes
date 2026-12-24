//! Scripts over one signal input and the measurements of what comes out.

use std::f64::consts::TAU;
use tutti_buffers::Float;
use tutti_nodes_contract::{Instance, Shape, Source, Step, played};
use tutti_nodes_resonator::{BowedString, BowedStringControls, HighestPitch, LowestPitch};
use tutti_units::Hz;

pub(crate) const RATE: f64 = 48_000.0;

/// `frames` frames with `signal` on the signal input and silent control inputs, in blocks of 64.
pub(crate) fn blocks(frames: usize, signal: Source) -> Vec<Step> {
    (0..frames)
        .step_by(64)
        .map(|at| Step::new((frames - at).min(64), signal, Source::Silence))
        .collect()
}

/// An impulse at frame `at` of `frames` frames.
pub(crate) fn impulse(frames: usize, at: u64) -> Vec<Step> {
    blocks(frames, Source::Impulse(at))
}

/// `script` with the control input `index` at `source` throughout.
pub(crate) fn driven(mut script: Vec<Step>, index: usize, source: Source) -> Vec<Step> {
    for step in &mut script {
        *step = step.with_control(index, source);
    }
    script
}

/// The mono output of a node of one signal and `controls` control inputs.
pub(crate) fn ring(instance: Instance<f64>, controls: usize, script: &[Step]) -> Vec<f64> {
    played(
        instance,
        Shape {
            signals: 1,
            controls,
        },
        script,
    )
}

/// The frequency in `low..=high` Hz, to 0.25 Hz, whose correlation with `signal` is the largest.
pub(crate) fn peak(signal: &[f64], low: f64, high: f64) -> f64 {
    let power = |hz: f64| {
        let (mut s, mut c) = (0.0, 0.0);
        for (n, y) in signal.iter().enumerate() {
            let phase = TAU * hz * n as f64 / RATE;
            s += y * phase.sin();
            c += y * phase.cos();
        }
        s * s + c * c
    };
    (0..)
        .map(|k| low + 0.25 * f64::from(k))
        .take_while(|&hz| hz <= high)
        .map(|hz| (power(hz), hz))
        .fold(
            (0.0, low),
            |best, next| {
                if next.0 > best.0 { next } else { best }
            },
        )
        .1
}

/// Panics unless the loudest frequency of `signal` near `want` Hz is within `bound` of it, a share
/// of `want`.
pub(crate) fn assert_pitch(signal: &[f64], want: f64, bound: f64, what: &str) {
    let got = peak(signal, 0.9 * want, 1.1 * want);
    assert!(
        (got - want).abs() <= bound * want,
        "{what}: {got} Hz, want {want} Hz"
    );
}

/// Panics unless `got` and `want` differ by at most `bound` at every frame.
pub(crate) fn assert_frames(got: &[f64], bound: f64, what: &str, want: impl Fn(usize) -> f64) {
    for (n, &y) in got.iter().enumerate() {
        let want = want(n);
        assert!(
            (y - want).abs() <= bound,
            "{what}: frame {n}: got {y}, want {want}"
        );
    }
}

/// The frequency of the largest correlation with `signal` within 3 percent of `near` Hz, to 0.01
/// cent, and the amplitude of the sine of that frequency in `signal`.
pub(crate) fn partial(signal: &[f64], near: f64) -> (f64, f64) {
    let amplitude = |hz: f64| {
        let (mut s, mut c) = (0.0, 0.0);
        for (n, y) in signal.iter().enumerate() {
            // A Hann window, so a partial elsewhere leaks next to nothing here.
            let w = 1.0 - (TAU * n as f64 / signal.len() as f64).cos();
            let phase = TAU * hz * n as f64 / RATE;
            s += w * y * phase.sin();
            c += w * y * phase.cos();
        }
        2.0 * s.hypot(c) / signal.len() as f64
    };
    // Narrows about the best of a few points until the step is under a hundredth of a cent.
    let (mut best, mut step) = (near, 0.005 * near);
    while step > 5e-6 * near {
        best = (-6..=6)
            .map(|k| best + f64::from(k) * step)
            .max_by(|&a, &b| amplitude(a).total_cmp(&amplitude(b)))
            .expect("a frequency");
        step /= 5.0;
    }
    (best, amplitude(best))
}

/// The distance of `got` from `want`, in cents.
pub(crate) fn cents(got: f64, want: f64) -> f64 {
    1_200.0 * (got / want).log2()
}

/// A bowed string of `frequency` over the widest range: [`LowestPitch::DEFAULT`] up to 6 kHz, an
/// eighth of [`RATE`], so its loop is oversampled.
pub(crate) fn bowed_wide<F: Float>(frequency: f64) -> (BowedString<F>, BowedStringControls) {
    let highest = HighestPitch::new(Hz::new(6_000.0)).expect("a pitch");
    BowedString::new(Hz::new(frequency), LowestPitch::DEFAULT, highest)
}
