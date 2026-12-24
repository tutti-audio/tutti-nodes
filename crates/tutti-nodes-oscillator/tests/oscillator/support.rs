//! What the tests of the oscillator share: building the node and reading what it plays.

use std::sync::{Arc, OnceLock};
use tutti_buffers::Float;
use tutti_dsp_fir::min_blep_step;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, Source, Step, render, render_honouring_idle};
use tutti_nodes_oscillator::{
    Chaos, ChaosSystem, Coefficient, HenonA, HenonB, LogisticRate, MinBlepOscillator, MinBlepTable,
    MinBlepWave, Noise, NoiseColour, Oscillator, OscillatorControls, OscillatorWave, StepSize,
    Wavetable, WavetableOscillator,
};
use tutti_param::Param;
use tutti_units::{Amplitude, Hz, Normalized};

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
    node: impl Node<F> + 'static,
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
pub(crate) fn play_plain<F: Float>(node: impl Node<F> + 'static, frames: usize) -> Vec<f64> {
    let block = frames.min(256);
    let step = Step::new(block, Source::Silence, Source::Silence);
    let script = vec![step; frames.div_ceil(block)];
    let rendered =
        render_honouring_idle(Instance::new(node), SHAPE, RenderConfig::default(), &script);
    let mut out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
    out.truncate(frames);
    out
}

/// What `node` plays over `blocks` blocks of `block` frames of a node of `shape`, with `controls`
/// on its control inputs in order (a control input past the list reads silence).
pub(crate) fn play_shaped<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    blocks: usize,
    block: usize,
    controls: &[Source],
) -> Vec<f64> {
    let mut step = Step::new(block, Source::Silence, Source::Silence);
    for (port, source) in controls.iter().enumerate() {
        step = step.with_control(port, *source);
    }
    render(
        Instance::new(node),
        shape,
        RenderConfig::default(),
        &vec![step; blocks],
    )
    .into_iter()
    .flatten()
    .collect()
}

/// What `node` plays over `frames` frames with every control input unwired, as the renderer calls a
/// node whose control inputs have nothing wired to them.
pub(crate) fn play_unwired<F: Float>(
    node: impl Node<F> + 'static,
    shape: Shape,
    frames: usize,
) -> Vec<f64> {
    let block = frames.min(256);
    let step = Step::new(block, Source::Silence, Source::Silence);
    let script = vec![step; frames.div_ceil(block)];
    let rendered =
        render_honouring_idle(Instance::new(node), shape, RenderConfig::default(), &script);
    let mut out: Vec<f64> = rendered.blocks.into_iter().flatten().collect();
    out.truncate(frames);
    out
}

/// A minBLEP table of 16 zero crossings each side at 64 entries to the sample (the figures of
/// Brandt's paper), built once.
pub(crate) fn table() -> Arc<MinBlepTable> {
    static TABLE: OnceLock<Arc<MinBlepTable>> = OnceLock::new();
    Arc::clone(TABLE.get_or_init(|| {
        let oversampling = 64.try_into().unwrap();
        let step = min_blep_step(oversampling, 16.try_into().unwrap()).unwrap();
        Arc::new(MinBlepTable::new(&step, oversampling).unwrap())
    }))
}

/// The samples in one waveform of the tables of the tests.
pub(crate) const CYCLE: usize = 64;

/// The waveforms of the tests' table, each of harmonics 1 to 5, so the table's first level (which
/// keeps `CYCLE / 4` harmonics) holds them whole.
pub(crate) fn waveform(which: usize, n: usize) -> f64 {
    let theta = std::f64::consts::TAU * n as f64 / CYCLE as f64;
    match which {
        0 => theta.sin() + 0.5 * (3.0 * theta).sin(),
        1 => 0.6 * (2.0 * theta).cos() + 0.3 * (5.0 * theta + 1.0).sin(),
        _ => 0.8 * (4.0 * theta + 0.5).sin() - 0.2 * theta.cos(),
    }
}

/// The table of `waveform(0)`, `waveform(1)` and `waveform(2)`.
pub(crate) fn wavetable<F: Float>() -> Arc<Wavetable<F>> {
    let cycles: Vec<Vec<F>> = (0..3)
        .map(|which| {
            (0..CYCLE)
                .map(|n| F::from_design(waveform(which, n)))
                .collect()
        })
        .collect();
    let views: Vec<&[F]> = cycles.iter().map(Vec::as_slice).collect();
    Arc::new(Wavetable::new(&views).unwrap())
}

/// Every source node of the crate but the existing oscillator, by index.
pub(crate) const SOURCES: [&str; 10] = [
    "minblep saw",
    "minblep square",
    "wavetable",
    "white noise",
    "pink noise",
    "brown noise",
    "logistic",
    "henon",
    "lorenz",
    "rossler",
];

/// The source node `which` of [`SOURCES`] at `amplitude`, its shape, the index of its amplitude
/// control input, and a handle on the amplitude cell. `tweak` is called with the index of each block
/// and the cell.
pub(crate) fn source<F: Float>(
    which: usize,
    amplitude: f64,
    mut tweak: impl FnMut(usize, &Param<Amplitude>) + 'static,
) -> (Instance<F>, Shape, usize) {
    let amplitude = Amplitude::new(amplitude).unwrap();
    let pitched = Shape {
        signals: 0,
        controls: 2,
    };
    let single = Shape {
        signals: 0,
        controls: 1,
    };
    let hz = Hz::new(1_000.0);
    macro_rules! build {
        ($node:expr, $cell:expr, $shape:expr, $at:expr) => {{
            let cell: Param<Amplitude> = $cell;
            (
                Instance::new($node).with_tweak(move |block| tweak(block, &cell)),
                $shape,
                $at,
            )
        }};
    }
    match which {
        0 | 1 => {
            let wave = if which == 0 {
                MinBlepWave::Saw
            } else {
                MinBlepWave::Square
            };
            let (node, controls) = MinBlepOscillator::<F>::new(wave, table(), hz, amplitude);
            build!(node, controls.amplitude, pitched, 1)
        }
        2 => {
            let (node, controls) =
                WavetableOscillator::<F>::new(wavetable(), hz, amplitude, Normalized::MIN);
            build!(
                node,
                controls.amplitude,
                Shape {
                    signals: 0,
                    controls: 3
                },
                1
            )
        }
        3..=5 => {
            let colour = [NoiseColour::White, NoiseColour::Pink, NoiseColour::Brown][which - 3];
            let (node, controls) = Noise::<F>::new(colour, 1, amplitude);
            build!(node, controls.amplitude, single, 0)
        }
        _ => {
            let (node, controls, _) = Chaos::<F>::new(system(which), amplitude).unwrap();
            let coefficients = match which {
                6 => 1,
                7 => 2,
                _ => 4,
            };
            build!(
                node,
                controls.amplitude,
                Shape {
                    signals: 0,
                    controls: 1 + coefficients
                },
                0
            )
        }
    }
}

/// The classical systems: the logistic map at 3.9, Henon at its classical values, Lorenz and
/// Rossler at theirs with a step of 0.01.
pub(crate) fn system(which: usize) -> ChaosSystem {
    let step = StepSize::new(0.01).unwrap();
    match which {
        6 => ChaosSystem::logistic(LogisticRate::new(3.9).unwrap()),
        7 => ChaosSystem::henon(HenonA::new(1.4).unwrap(), HenonB::new(0.3).unwrap()),
        8 => ChaosSystem::lorenz(tutti_nodes_oscillator::Lorenz::classical(), step),
        _ => ChaosSystem::rossler(tutti_nodes_oscillator::Rossler::classical(), step),
    }
}

/// A coefficient of a flow.
pub(crate) fn coefficient(value: f64) -> Coefficient {
    Coefficient::new(value).unwrap()
}

/// The power outside the lines of a signal that holds `cycles` whole cycles of its fundamental in
/// its last `window` samples, relative to the power of the fundamental, in decibels.
///
/// The harmonics `1..=harmonics` of `cycles / window` are the signal's own lines, and so is the
/// mean; the rest of the mean square is what the band-limit left of the wave's folded partials. The
/// harmonics below Nyquist must be a whole number of bins apart (a `cycles` and `window` that are
/// co-prime), or they fall on each other.
pub(crate) fn off_the_lines_db(
    signal: &[f64],
    cycles_in_window: usize,
    window: usize,
    harmonics: usize,
) -> f64 {
    let tail = &signal[signal.len() - window..];
    let mean = tail.iter().sum::<f64>() / window as f64;
    let power = tail.iter().map(|y| y * y).sum::<f64>() / window as f64;
    let line = |h: usize| {
        let w = std::f64::consts::TAU * (h * cycles_in_window) as f64 / window as f64;
        let (re, im) = tutti_dsp_fixtures::dtft(tail, w);
        2.0 * (re * re + im * im) / (window as f64 * window as f64)
    };
    let on_the_lines: f64 = mean * mean + (1..=harmonics).map(line).sum::<f64>();
    let off = (power - on_the_lines).max(0.0);
    10.0 * (off / line(1)).log10()
}
