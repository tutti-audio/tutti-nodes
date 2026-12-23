//! Scripts over one signal input and the measurements of what comes out.

use std::f64::consts::TAU;
use tutti_nodes_contract::{Instance, Shape, Source, Step, played};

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
