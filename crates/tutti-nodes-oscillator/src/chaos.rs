//! The chaos node.

use crate::source::{amplitude_control, scaled_by_amplitude};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_chaos as dsp;
use tutti_graph_node::{AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::Amplitude;

/// The cell an app writes to move a [`Chaos`] node; clones share it.
#[derive(Clone, Debug)]
pub struct ChaosControls {
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and the
    /// result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

/// The system a [`Chaos`] node runs and the state it starts from.
///
/// A map is iterated once a sample; a flow is integrated by one fourth-order Runge-Kutta step of
/// its [`StepSize`](dsp::StepSize) a sample, in the flow's own time. A start the system's bound
/// does not contain is refused by [`Chaos::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum ChaosSystem {
    /// The logistic map from `start`, in `(0, 1)`.
    Logistic {
        /// The map.
        map: dsp::Logistic,
        /// The first state.
        start: f64,
    },
    /// The Henon map from `start`, the pair `(x, y)`.
    Henon {
        /// The map.
        map: dsp::Henon,
        /// The first state.
        start: [f64; 2],
    },
    /// The Lorenz system from `start`, the triple `(x, y, z)`.
    Lorenz {
        /// The flow.
        flow: dsp::Lorenz,
        /// The integration step.
        step: dsp::StepSize,
        /// The first state.
        start: [f64; 3],
    },
    /// The Rossler system from `start`, the triple `(x, y, z)`.
    Rossler {
        /// The flow.
        flow: dsp::Rossler,
        /// The integration step.
        step: dsp::StepSize,
        /// The first state.
        start: [f64; 3],
    },
}

impl ChaosSystem {
    /// The logistic map at `rate`, from the state 0.3.
    #[must_use]
    pub const fn logistic(rate: dsp::LogisticRate) -> Self {
        Self::Logistic {
            map: dsp::Logistic::new(rate),
            start: 0.3,
        }
    }

    /// The Henon map with the parameters `a` and `b`, from the origin.
    #[must_use]
    pub const fn henon(a: dsp::HenonA, b: dsp::HenonB) -> Self {
        Self::Henon {
            map: dsp::Henon::new(a, b),
            start: [0.0, 0.0],
        }
    }

    /// The Lorenz system `flow` integrated by `step`, from the state `(1, 1, 1)`.
    #[must_use]
    pub const fn lorenz(flow: dsp::Lorenz, step: dsp::StepSize) -> Self {
        Self::Lorenz {
            flow,
            step,
            start: [1.0, 1.0, 1.0],
        }
    }

    /// The Rossler system `flow` integrated by `step`, from the state `(1, 1, 1)`.
    #[must_use]
    pub const fn rossler(flow: dsp::Rossler, step: dsp::StepSize) -> Self {
        Self::Rossler {
            flow,
            step,
            start: [1.0, 1.0, 1.0],
        }
    }
}

/// The runner of a system, in the width of the graph.
#[derive(Clone, Debug)]
enum Runner<F: Float> {
    Logistic(dsp::Iterated<F, dsp::Logistic, 1>),
    Henon(dsp::Iterated<F, dsp::Henon, 2>),
    Lorenz(dsp::Integrated<F, dsp::Lorenz, 3>),
    Rossler(dsp::Integrated<F, dsp::Rossler, 3>),
}

impl<F: Float> Runner<F> {
    fn new(system: ChaosSystem) -> Option<Self> {
        let start = F::from_design;
        match system {
            ChaosSystem::Logistic { map, start: x } => {
                dsp::Iterated::new(map, [start(x)]).map(Self::Logistic)
            }
            ChaosSystem::Henon { map, start: x } => {
                dsp::Iterated::new(map, x.map(start)).map(Self::Henon)
            }
            ChaosSystem::Lorenz {
                flow,
                step,
                start: x,
            } => dsp::Integrated::new(flow, step, x.map(start)).map(Self::Lorenz),
            ChaosSystem::Rossler {
                flow,
                step,
                start: x,
            } => dsp::Integrated::new(flow, step, x.map(start)).map(Self::Rossler),
        }
    }

    fn process(&mut self, out: &mut [F]) {
        match self {
            Self::Logistic(orbit) => orbit.process(out),
            Self::Henon(orbit) => orbit.process(out),
            Self::Lorenz(orbit) => orbit.process(out),
            Self::Rossler(orbit) => orbit.process(out),
        }
    }
}

/// A chaos generator over tutti-dsp-chaos: a map iterated or a flow integrated once a sample, of a
/// system chosen when it is built.
///
/// The output is the dsp's, within `[-1, 1]` before the amplitude: `2x - 1` for the logistic map
/// and the first coordinate scaled into that range for the others. An orbit that leaves the
/// system's bound is put back at its start, so the output is always finite. The same system and
/// start give the same samples bit for bit, however a stretch is cut into blocks, and every prepare
/// of the node starts the orbit again at its start. The system has one step a sample, so the node
/// has no frequency control: the system's own parameters set how fast the output moves.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the amplitude control input, mono, an offset in decibels;
/// 2. audio output 0: the generator, mono.
///
/// There is no signal input and the node has no latency.
///
/// # Controls
///
/// The amplitude scales the output. The control input is read at every frame; while it reads
/// silence the amplitude is read once per block.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent control input writes `+0.0` to the whole block, marks
/// the output silent for the renderer and leaves the orbit where it was. The node never reports
/// idle: it is a generator, a write to its amplitude cell wakes nothing, and a skipped node would
/// stay silent after the amplitude is raised.
///
/// # Example
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_oscillator::{Chaos, ChaosSystem, LogisticRate};
/// use tutti_units::Amplitude;
///
/// let system = ChaosSystem::logistic(LogisticRate::new(3.9).unwrap());
/// let (mut chaos, _controls) = Chaos::<f32>::new(system, Amplitude::new(0.5).unwrap()).unwrap();
/// let (declaration, _processor) = chaos.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Chaos<F: Float> {
    runner: Runner<F>,
    amplitude: Param<Amplitude>,
}

impl<F: Float> Chaos<F> {
    /// A generator of `system` at `amplitude`, and the cell that moves the amplitude; `None` when
    /// the system's bound does not contain its start.
    #[must_use]
    pub fn new(system: ChaosSystem, amplitude: Amplitude) -> Option<(Self, ChaosControls)> {
        let controls = ChaosControls {
            amplitude: Param::new(amplitude),
        };
        let node = Self {
            runner: Runner::new(system)?,
            amplitude: controls.amplitude.clone(),
        };
        Some((node, controls))
    }
}

impl<F: Float> Node<F> for Chaos<F> {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let amplitude = amplitude_control(&mut ports, self.amplitude.clone());
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = ChaosProcessor {
            runner: self.runner.clone(),
            amplitude,
            out,
        };
        Ok(ports.finish_unwoken(processor))
    }
}

struct ChaosProcessor<F: Float> {
    runner: Runner<F>,
    amplitude: Control<Amplitude>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for ChaosProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let runner = &mut self.runner;
        scaled_by_amplitude(io, &self.amplitude, self.out, |samples| {
            runner.process(samples);
        });
    }
}
