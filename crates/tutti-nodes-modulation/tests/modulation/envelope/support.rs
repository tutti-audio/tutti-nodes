//! The node the tests build and the scripts that gate it.

use tutti_buffers::Float;
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_nodes_contract::played;
use tutti_nodes_modulation::{Envelope, EnvelopeControls};
use tutti_units::{Normalized, Seconds};

/// The gate and the trigger, then the six control inputs.
pub(crate) const SHAPE: Shape = Shape::new(2, 6);

/// The positions of the control inputs.
pub(crate) const DELAY: usize = 0;
pub(crate) const ATTACK: usize = 1;
pub(crate) const HOLD: usize = 2;
pub(crate) const DECAY: usize = 3;
pub(crate) const SUSTAIN: usize = 4;
pub(crate) const RELEASE: usize = 5;

/// `frames` frames at 48 kHz.
pub(crate) fn frames(frames: u32) -> Seconds {
    Seconds::new(f64::from(frames) / 48_000.0)
}

pub(crate) fn level(value: f64) -> Normalized {
    Normalized::new(value).unwrap()
}

/// An envelope of these frames of attack, decay and release, sustaining at `sustain`.
pub(crate) fn envelope<F: Float>(
    attack: u32,
    decay: u32,
    sustain: f64,
    release: u32,
) -> (Envelope<F>, EnvelopeControls) {
    Envelope::new(
        frames(attack),
        frames(decay),
        level(sustain),
        frames(release),
    )
}

/// A step of `frames` frames with the gate at `gate`, no trigger and silent control inputs.
pub(crate) fn gate(frames: usize, gate: Source) -> InputBlock {
    InputBlock::new(frames, gate, Source::Silence).with_signal(1, Source::Silence)
}

/// A gate that is high for `high` frames and low for `low`, in blocks of at most 64 frames.
pub(crate) fn note(high: usize, low: usize) -> Vec<InputBlock> {
    let mut script = blocks(high, Source::Constant(1.0));
    script.extend(blocks(low, Source::Silence));
    script
}

/// `total` frames with the gate at `source`, in blocks of at most 64 frames.
pub(crate) fn blocks(total: usize, source: Source) -> Vec<InputBlock> {
    (0..total)
        .step_by(64)
        .map(|at| gate((total - at).min(64), source))
        .collect()
}

/// The level of `instance` over `script`.
pub(crate) fn levels(instance: Instance<f64>, script: &[InputBlock]) -> Vec<f64> {
    played(instance, SHAPE, script)
}

/// Panics unless `got[from + i]` is `want(i)` within 1e-12 for `i` below `len`.
pub(crate) fn assert_stretch(
    got: &[f64],
    from: usize,
    len: usize,
    what: &str,
    want: impl Fn(f64) -> f64,
) {
    for i in 0..len {
        let (got, want) = (got[from + i], want(i as f64));
        assert!(
            (got - want).abs() <= 1e-12,
            "{what}: frame {}: got {got}, want {want}",
            from + i
        );
    }
}
