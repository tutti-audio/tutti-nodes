//! The nodes the tests build and what they play.

use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float, PlanesBuf};
use tutti_graph_contract::{InputBlock, Instance, Shape, Source};
use tutti_nodes_contract::played;
use tutti_nodes_synthesis::{
    Additive, AdditiveControls, Algorithm, Fm, FmControls, FmPatch, Fof, FofControls,
    GrainControls, GrainSource, Grains, MaxGrains, Operator, OperatorCount, OperatorFrequency,
    OperatorSpec, Partial, Partials, PulseCount, Route, Vosim, VosimControls,
};
use tutti_units::{FrequencyRatio, Hz, SampleRate, Seconds};

pub(crate) const RATE: f64 = 48_000.0;

/// Each node is its control inputs alone.
pub(crate) const fn shape(controls: usize) -> Shape {
    Shape::new(0, controls)
}

/// `frames` frames with silent control inputs, in blocks of 64.
pub(crate) fn quiet(frames: usize) -> Vec<InputBlock> {
    (0..frames)
        .step_by(64)
        .map(|at| InputBlock::new((frames - at).min(64), Source::Silence, Source::Silence))
        .collect()
}

/// `script` with the control input `index` at `source` throughout.
pub(crate) fn driven(mut script: Vec<InputBlock>, index: usize, source: Source) -> Vec<InputBlock> {
    for step in &mut script {
        *step = step.with_control(index, source);
    }
    script
}

/// The mono output of a node of `controls` control inputs.
pub(crate) fn play(instance: Instance<f64>, controls: usize, script: &[InputBlock]) -> Vec<f64> {
    played(instance, shape(controls), script)
}

/// One operator modulating another, at these ratios of the voice's frequency.
pub(crate) fn pair(modulator: f64, carrier: f64) -> FmPatch {
    let ratio = |r| OperatorSpec::new(OperatorFrequency::Ratio(FrequencyRatio::new(r).unwrap()));
    FmPatch::new(Algorithm::chain(OperatorCount::new(2).unwrap()))
        .with_operators(&[ratio(modulator), ratio(carrier)])
}

/// One operator that modulates itself.
pub(crate) fn fed_back() -> FmPatch {
    let (only, count) = (Operator::new(0).unwrap(), OperatorCount::new(1).unwrap());
    let route = Route {
        modulator: only,
        target: only,
    };
    let routes: &[Route] = &[route];
    let carriers: &[Operator] = &[only];
    FmPatch::new(Algorithm::try_from((count, routes, carriers)).unwrap())
}

pub(crate) fn fm<F: Float>() -> (Fm<F>, FmControls) {
    Fm::new(pair(1.0, 5.0), Hz::new(1_000.0))
}

/// `(ratio, amplitude)` of the partials of [`additive`]; the last is above Nyquist at 1 kHz.
pub(crate) const PARTIALS: [(f64, f64); 3] = [(1.0, 0.5), (3.0, 0.25), (30.0, 0.125)];

pub(crate) fn additive<F: Float>() -> (Additive<F>, AdditiveControls) {
    let partials = PARTIALS.map(|(ratio, amplitude)| {
        Partial::new(
            FrequencyRatio::new(ratio).unwrap(),
            tutti_units::Amplitude::clamped(amplitude),
        )
    });
    Additive::new(
        Partials::try_from(partials.as_slice()).unwrap(),
        Hz::new(1_000.0),
    )
}

/// Three pulses, a period of 100 frames and pulses 10 frames wide.
pub(crate) fn vosim<F: Float>() -> (Vosim<F>, VosimControls) {
    Vosim::new(
        PulseCount::new(3).unwrap(),
        Hz::new(480.0),
        Hz::new(4_800.0),
    )
}

/// A grain every 100 frames, each rising over 24 and lasting 240.
pub(crate) fn fof<F: Float>(grains: u16) -> (Fof<F>, FofControls) {
    let (node, controls) = Fof::new(
        MaxGrains::new(grains).unwrap(),
        Hz::new(480.0),
        Hz::new(3_000.0),
    );
    controls.rise.store(Seconds::new(24.0 / RATE));
    controls.duration.store(Seconds::new(240.0 / RATE));
    (node, controls)
}

/// A recording of 1000 frames whose frame `i` is `value(i)`.
pub(crate) fn recording<F: Float>(value: impl Fn(usize) -> f64) -> GrainSource<F> {
    let samples: Vec<F> = (0..1_000).map(|i| F::from_design(value(i))).collect();
    let audio = PlanesBuf::from_mono(&samples);
    GrainSource::new(Arc::new(audio), SampleRate::new(RATE).unwrap())
}

/// A grain of `length` frames every 100 frames of a ramp, frame `i` of which is `i / 1000`.
pub(crate) fn grains<F: Float>(length: u32, most: u16) -> (Grains<F>, GrainControls) {
    Grains::new(
        ChannelMap::MONO,
        recording(|i| i as f64 / 1_000.0),
        MaxGrains::new(most).unwrap(),
        11,
        Hz::new(480.0),
        Seconds::new(f64::from(length) / RATE),
    )
}
