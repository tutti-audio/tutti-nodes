//! The chaos node.

use crate::source::{amplitude_control, scaled_by_amplitude};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_chaos as dsp;
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInputs, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_param::{Controls, Param, ParamValue};
use tutti_rt_metrics::SharedCounter;
use tutti_units::{Amplitude, Losses, Quantity};

/// The frames between two reads of the coefficients.
const GRID: usize = 16;

/// The most coefficients a system has: the three of a flow and its step.
const COEFFICIENTS: usize = 4;

/// The cells of the coefficients of a system, one variant for each [`ChaosSystem`].
///
/// A control input adds to its cell, and the sum is kept in the range of the cell's type.
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub enum ChaosCoefficients {
    /// The logistic map's.
    Logistic {
        /// The rate `r`.
        rate: Param<dsp::LogisticRate>,
    },
    /// The Henon map's.
    Henon {
        /// The parameter `a`.
        a: Param<dsp::HenonA>,
        /// The parameter `b`.
        b: Param<dsp::HenonB>,
    },
    /// The Lorenz system's.
    Lorenz {
        /// The coefficient `sigma`.
        sigma: Param<dsp::Coefficient>,
        /// The coefficient `rho`.
        rho: Param<dsp::Coefficient>,
        /// The coefficient `beta`.
        beta: Param<dsp::Coefficient>,
        /// The integration step.
        step: Param<dsp::StepSize>,
    },
    /// The Rossler system's.
    Rossler {
        /// The coefficient `a`.
        a: Param<dsp::Coefficient>,
        /// The coefficient `b`.
        b: Param<dsp::Coefficient>,
        /// The coefficient `c`.
        c: Param<dsp::Coefficient>,
        /// The integration step.
        step: Param<dsp::StepSize>,
    },
}

/// The cells an app writes to move a [`Chaos`] node, and what it reads of it; clones share them.
#[derive(Clone, Debug, Controls)]
pub struct ChaosControls {
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and the
    /// result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// The coefficients of the system the node was built with.
    pub coefficients: ChaosCoefficients,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: ChaosReadings,
}

/// What a [`Chaos`] node reports; clones share the counts.
#[derive(Clone, Debug, Default)]
pub struct ChaosReadings {
    /// Since the node was built, and only growing: `refused` counts the changes of the
    /// coefficients the dsp refused, because the new system's bound does not contain the start,
    /// and `lost` the times the orbit left the bound and was put back at the start.
    pub losses: SharedCounter<Losses>,
}

/// The system a [`Chaos`] node runs and the state it starts from.
///
/// A map is iterated once a sample; a flow is integrated by one fourth-order Runge-Kutta step of
/// its [`StepSize`](dsp::StepSize) a sample, in the flow's own time. A start the system's bound
/// does not contain is refused by [`Chaos::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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

/// The runner of a system, in the width of the graph, and the cells of its coefficients.
#[derive(Clone, Debug)]
enum Built<F: Float> {
    Logistic {
        orbit: dsp::Iterated<F, dsp::Logistic, 1>,
        rate: Param<dsp::LogisticRate>,
    },
    Henon {
        orbit: dsp::Iterated<F, dsp::Henon, 2>,
        a: Param<dsp::HenonA>,
        b: Param<dsp::HenonB>,
    },
    Lorenz {
        orbit: dsp::Integrated<F, dsp::Lorenz, 3>,
        sigma: Param<dsp::Coefficient>,
        rho: Param<dsp::Coefficient>,
        beta: Param<dsp::Coefficient>,
        step: Param<dsp::StepSize>,
    },
    Rossler {
        orbit: dsp::Integrated<F, dsp::Rossler, 3>,
        a: Param<dsp::Coefficient>,
        b: Param<dsp::Coefficient>,
        c: Param<dsp::Coefficient>,
        step: Param<dsp::StepSize>,
    },
}

impl<F: Float> Built<F> {
    /// The runner of `system` with cells at its coefficients; `None` when the system's bound does
    /// not contain its start.
    fn new(system: ChaosSystem) -> Option<Self> {
        let at = F::from_design;
        match system {
            ChaosSystem::Logistic { map, start } => Some(Self::Logistic {
                orbit: dsp::Iterated::new(map, [at(start)])?,
                rate: Param::new(map.rate()),
            }),
            ChaosSystem::Henon { map, start } => Some(Self::Henon {
                orbit: dsp::Iterated::new(map, start.map(at))?,
                a: Param::new(map.a()),
                b: Param::new(map.b()),
            }),
            ChaosSystem::Lorenz { flow, step, start } => Some(Self::Lorenz {
                orbit: dsp::Integrated::new(flow, step, start.map(at))?,
                sigma: Param::new(flow.sigma()),
                rho: Param::new(flow.rho()),
                beta: Param::new(flow.beta()),
                step: Param::new(step),
            }),
            ChaosSystem::Rossler { flow, step, start } => Some(Self::Rossler {
                orbit: dsp::Integrated::new(flow, step, start.map(at))?,
                a: Param::new(flow.a()),
                b: Param::new(flow.b()),
                c: Param::new(flow.c()),
                step: Param::new(step),
            }),
        }
    }

    /// The cells, for the app.
    fn cells(&self) -> ChaosCoefficients {
        match self {
            Self::Logistic { rate, .. } => ChaosCoefficients::Logistic { rate: rate.clone() },
            Self::Henon { a, b, .. } => ChaosCoefficients::Henon {
                a: a.clone(),
                b: b.clone(),
            },
            Self::Lorenz {
                sigma,
                rho,
                beta,
                step,
                ..
            } => ChaosCoefficients::Lorenz {
                sigma: sigma.clone(),
                rho: rho.clone(),
                beta: beta.clone(),
                step: step.clone(),
            },
            Self::Rossler { a, b, c, step, .. } => ChaosCoefficients::Rossler {
                a: a.clone(),
                b: b.clone(),
                c: c.clone(),
                step: step.clone(),
            },
        }
    }

    /// The runner with a control input declared for each cell, in the order of the fields.
    fn steered(&self, ports: &mut Ports) -> Steered<F> {
        match self {
            Self::Logistic { orbit, rate } => Steered::Logistic {
                orbit: orbit.clone(),
                rate: rate_input(ports, rate),
            },
            Self::Henon { orbit, a, b } => Steered::Henon {
                orbit: orbit.clone(),
                a: henon_a_input(ports, a),
                b: henon_b_input(ports, b),
            },
            Self::Lorenz {
                orbit,
                sigma,
                rho,
                beta,
                step,
            } => Steered::Lorenz {
                orbit: orbit.clone(),
                sigma: coefficient_input(ports, sigma),
                rho: coefficient_input(ports, rho),
                beta: coefficient_input(ports, beta),
                step: step_input(ports, step),
            },
            Self::Rossler {
                orbit,
                a,
                b,
                c,
                step,
            } => Steered::Rossler {
                orbit: orbit.clone(),
                a: coefficient_input(ports, a),
                b: coefficient_input(ports, b),
                c: coefficient_input(ports, c),
                step: step_input(ports, step),
            },
        }
    }
}

/// Adds the control input of the logistic rate to `ports`: `cell` moved linearly and kept in the range of its
/// type.
fn rate_input(ports: &mut Ports, cell: &Param<dsp::LogisticRate>) -> Control<dsp::LogisticRate> {
    let range = dsp::LogisticRate::MIN..=dsp::LogisticRate::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of the Henon map's `a` to `ports`: `cell` moved linearly and kept in the range of its
/// type.
fn henon_a_input(ports: &mut Ports, cell: &Param<dsp::HenonA>) -> Control<dsp::HenonA> {
    let range = dsp::HenonA::MIN..=dsp::HenonA::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of the Henon map's `b` to `ports`: `cell` moved linearly and kept in the range of its
/// type.
fn henon_b_input(ports: &mut Ports, cell: &Param<dsp::HenonB>) -> Control<dsp::HenonB> {
    let range = dsp::HenonB::MIN..=dsp::HenonB::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of a coefficient of a flow to `ports`: `cell` moved linearly and kept in the range of its
/// type.
fn coefficient_input(
    ports: &mut Ports,
    cell: &Param<dsp::Coefficient>,
) -> Control<dsp::Coefficient> {
    let range = dsp::Coefficient::MIN..=dsp::Coefficient::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of the step of a flow to `ports`: `cell` moved linearly and kept in the range of its
/// type.
fn step_input(ports: &mut Ports, cell: &Param<dsp::StepSize>) -> Control<dsp::StepSize> {
    let range = dsp::StepSize::MIN..=dsp::StepSize::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// The runner of a system and the control inputs of its coefficients.
#[derive(Clone, Debug)]
enum Steered<F: Float> {
    Logistic {
        orbit: dsp::Iterated<F, dsp::Logistic, 1>,
        rate: Control<dsp::LogisticRate>,
    },
    Henon {
        orbit: dsp::Iterated<F, dsp::Henon, 2>,
        a: Control<dsp::HenonA>,
        b: Control<dsp::HenonB>,
    },
    Lorenz {
        orbit: dsp::Integrated<F, dsp::Lorenz, 3>,
        sigma: Control<dsp::Coefficient>,
        rho: Control<dsp::Coefficient>,
        beta: Control<dsp::Coefficient>,
        step: Control<dsp::StepSize>,
    },
    Rossler {
        orbit: dsp::Integrated<F, dsp::Rossler, 3>,
        a: Control<dsp::Coefficient>,
        b: Control<dsp::Coefficient>,
        c: Control<dsp::Coefficient>,
        step: Control<dsp::StepSize>,
    },
}

/// A coefficient where `reading` says: the cell, moved by its control input at a frame of the
/// block when there is one.
fn read<F: Float, U>(control: &Control<U>, reading: Option<(&AudioInputs<'_, '_, F>, usize)>) -> f64
where
    U: ParamValue + Quantity + Send + Sync + 'static,
{
    reading.map_or_else(
        || control.value(),
        |(inputs, frame)| control.value_at(inputs, frame),
    )
}

impl<F: Float> Steered<F> {
    /// The coefficients of the system, in the order of the control inputs, then zeros.
    fn values(&self, reading: Option<(&AudioInputs<'_, '_, F>, usize)>) -> [f64; COEFFICIENTS] {
        match self {
            Self::Logistic { rate, .. } => [read(rate, reading), 0.0, 0.0, 0.0],
            Self::Henon { a, b, .. } => [read(a, reading), read(b, reading), 0.0, 0.0],
            Self::Lorenz {
                sigma,
                rho,
                beta,
                step,
                ..
            } => [
                read(sigma, reading),
                read(rho, reading),
                read(beta, reading),
                read(step, reading),
            ],
            Self::Rossler { a, b, c, step, .. } => [
                read(a, reading),
                read(b, reading),
                read(c, reading),
                read(step, reading),
            ],
        }
    }

    /// Gives the orbit the coefficients `values`, in the order of [`values`](Self::values); the
    /// orbit goes on from its state.
    fn retarget(&mut self, values: [f64; COEFFICIENTS]) -> Result<(), dsp::StartOutsideBound> {
        let [w, x, y, z] = values;
        match self {
            Self::Logistic { orbit, .. } => {
                orbit.retarget(dsp::Logistic::new(dsp::LogisticRate::clamped(w)))
            }
            Self::Henon { orbit, .. } => orbit.retarget(dsp::Henon::new(
                dsp::HenonA::clamped(w),
                dsp::HenonB::clamped(x),
            )),
            Self::Lorenz { orbit, .. } => orbit.retarget(
                dsp::Lorenz::new(
                    dsp::Coefficient::clamped(w),
                    dsp::Coefficient::clamped(x),
                    dsp::Coefficient::clamped(y),
                ),
                dsp::StepSize::clamped(z),
            ),
            Self::Rossler { orbit, .. } => orbit.retarget(
                dsp::Rossler::new(
                    dsp::Coefficient::clamped(w),
                    dsp::Coefficient::clamped(x),
                    dsp::Coefficient::clamped(y),
                ),
                dsp::StepSize::clamped(z),
            ),
        }
    }

    fn process(&mut self, out: &mut [F]) {
        match self {
            Self::Logistic { orbit, .. } => orbit.process(out),
            Self::Henon { orbit, .. } => orbit.process(out),
            Self::Lorenz { orbit, .. } => orbit.process(out),
            Self::Rossler { orbit, .. } => orbit.process(out),
        }
    }

    /// The times the orbit was put back at its start.
    fn resets(&self) -> u64 {
        match self {
            Self::Logistic { orbit, .. } => orbit.resets(),
            Self::Henon { orbit, .. } => orbit.resets(),
            Self::Lorenz { orbit, .. } => orbit.resets(),
            Self::Rossler { orbit, .. } => orbit.resets(),
        }
    }
}

/// The steered runner and what it was last given.
#[derive(Debug)]
struct Orbit<F: Float> {
    steered: Steered<F>,
    designed: DesignedValues<COEFFICIENTS>,
    /// The resets already counted.
    resets: u64,
    losses: SharedCounter<Losses>,
}

impl<F: Float> Orbit<F> {
    /// Gives the runner `values` if they moved; a refusal is counted and changes nothing.
    fn aim(&mut self, values: [f64; COEFFICIENTS]) {
        if self.designed.update(values) && self.steered.retarget(values).is_err() {
            self.losses.add(Losses::refused(1));
        }
    }

    /// Counts the resets since the last count.
    fn count_resets(&mut self) {
        let resets = self.steered.resets();
        if resets != self.resets {
            self.losses.add(Losses::lost(resets - self.resets));
            self.resets = resets;
        }
    }
}

/// A chaos generator over tutti-dsp-chaos: a map iterated or a flow integrated once a sample, of a
/// system chosen when it is built, whose coefficients move while it sounds.
///
/// The output is the dsp's, within `[-1, 1]` before the amplitude: `2x - 1` for the logistic map
/// and the first coordinate scaled into that range for the others. An orbit that leaves the
/// system's bound is put back at its start, so the output is always finite. The same system,
/// writes and start give the same samples bit for bit, however a stretch is cut into blocks, and
/// every prepare of the node starts the orbit again at its start. The system has one step a
/// sample, so the node has no frequency control: the system's own coefficients, and the step of a
/// flow, set how fast the output moves.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the amplitude control input, mono, an offset in decibels;
/// 2. a mono control input for each coefficient of the system, an offset added to it, in the order
///    of the fields of its [`ChaosCoefficients`] variant;
/// 3. audio output 0: the generator, mono.
///
/// There is no signal input and the node has no latency.
///
/// # Controls
///
/// The amplitude scales the output. Its control input is read at every frame; while it reads
/// silence the amplitude is read once per block. The coefficients are read every 16 frames
/// (counted from frame 0 of the graph's outputs) and the orbit takes them from the state it is in,
/// so a change neither restarts it nor moves the output at that frame. A change the dsp refuses
/// keeps every coefficient as it was and is counted in [`ChaosReadings`]: of the systems here only
/// the Lorenz system refuses, when `sigma + rho` leaves its start outside its bound.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent control input writes `+0.0` to the whole block, marks
/// the output silent for the renderer and leaves the orbit where it was. The node then reports idle,
/// and the renderer skips it until a control input has sound or one of its cells is written. At any
/// other amplitude it never reports.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::{Chaos, ChaosSystem, LogisticRate};
/// use tutti_units::Amplitude;
///
/// let system = ChaosSystem::logistic(LogisticRate::new(3.9).unwrap());
/// let (mut chaos, controls) =
///     Chaos::<f32>::new(system, Amplitude::new(0.5).unwrap()).unwrap();
/// let (declaration, _processor) = prepare_alone(&mut chaos, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// assert_eq!(controls.readings.losses.get(), Default::default());
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Chaos<F: Float> {
    built: Built<F>,
    controls: ChaosControls,
}

impl<F: Float> Chaos<F> {
    /// A generator of `system` at `amplitude`, and the cells that move it, with what it reports
    /// in [`readings`](ChaosControls::readings); `None` when the system's bound does not contain
    /// its start.
    #[must_use]
    pub fn new(system: ChaosSystem, amplitude: Amplitude) -> Option<(Self, ChaosControls)> {
        let built = Built::new(system)?;
        let controls = ChaosControls {
            amplitude: Param::new(amplitude),
            coefficients: built.cells(),
            readings: ChaosReadings::default(),
        };
        let node = Self {
            built,
            controls: controls.clone(),
        };
        Some((node, controls))
    }
}

impl<F: Float> Node<F> for Chaos<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let amplitude = amplitude_control(&mut ports, self.controls.amplitude.clone());
        let steered = self.built.steered(&mut ports);
        let out = ports.audio_output(ChannelMap::MONO);
        let mut orbit = Orbit {
            steered,
            // No coefficient is NaN, so the first aim is made.
            designed: DesignedValues::new([f64::NAN; COEFFICIENTS]),
            resets: 0,
            losses: self.controls.readings.losses.clone(),
        };
        let values = orbit.steered.values(None);
        orbit.aim(values);
        let processor = ChaosProcessor {
            orbit,
            amplitude,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct ChaosProcessor<F: Float> {
    orbit: Orbit<F>,
    amplitude: Control<Amplitude>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for ChaosProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let off = {
            let (inputs, _) = io.audio();
            let off = self.amplitude.is_silent(&inputs) && self.amplitude.value() == 0.0;
            // An orbit that stands still takes the coefficients at the same grid points, so where
            // it starts again does not depend on whether the node was called.
            if off {
                for cell in Grid::new(GRID).cells(first, frames) {
                    if cell.on_grid {
                        let values = self.orbit.steered.values(Some((&inputs, cell.range.start)));
                        self.orbit.aim(values);
                    }
                }
            }
            off
        };
        let orbit = &mut self.orbit;
        scaled_by_amplitude(io, &self.amplitude, self.out, |inputs, samples| {
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let values = orbit.steered.values(Some((inputs, cell.range.start)));
                    orbit.aim(values);
                }
                orbit.steered.process(&mut samples[cell.range]);
            }
        });
        if !off {
            orbit.count_resets();
        }
    }
}
