//! What the tests of the oscillator share: building the node and reading what it plays.

use tutti_buffers::Float;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Shape, Source, Step, render, render_honouring_idle};
use tutti_nodes_oscillator::{Oscillator, OscillatorControls, OscillatorWave};
use tutti_units::{Amplitude, Hz};

/// The two control inputs and no signal input.
pub(crate) const SHAPE: Shape = Shape {
    signals: 0,
    controls: 2,
};

pub(crate) const RATE: f64 = 48_000.0;

pub(crate) const WAVES: [OscillatorWave; 4] = [
    OscillatorWave::Sine,
    OscillatorWave::Saw,
    OscillatorWave::Square,
    OscillatorWave::Triangle,
];

pub(crate) fn oscillator<F: Float>(
    wave: OscillatorWave,
    frequency: f64,
    amplitude: f64,
) -> (Oscillator<F>, OscillatorControls) {
    Oscillator::new(wave, Hz::new(frequency), Amplitude::new(amplitude).unwrap())
}

/// What the oscillator plays over `blocks` blocks of `block` frames with `frequency_in` and
/// `amplitude_in` on its control inputs.
pub(crate) fn play<F: Float>(
    node: Oscillator<F>,
    blocks: usize,
    block: usize,
    frequency_in: Source,
    amplitude_in: Source,
) -> Vec<f64> {
    let step = Step::new(block, Source::Silence, Source::Silence)
        .with_control(0, frequency_in)
        .with_control(1, amplitude_in);
    render(
        Instance::new(node),
        SHAPE,
        RenderConfig::default(),
        &vec![step; blocks],
    )
    .into_iter()
    .flatten()
    .collect()
}

/// What the oscillator plays over `frames` frames with both control inputs unwired: flagged
/// silent, as the renderer calls a node whose control inputs have nothing wired to them.
pub(crate) fn play_plain<F: Float>(node: Oscillator<F>, frames: usize) -> Vec<f64> {
    let block = frames.min(256);
    let step = Step::new(block, Source::Silence, Source::Silence);
    let script = vec![step; frames.div_ceil(block)];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    let mut out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
    out.truncate(frames);
    out
}
