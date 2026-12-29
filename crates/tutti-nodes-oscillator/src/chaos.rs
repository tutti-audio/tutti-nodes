//! The chaos node.

use crate::source::{amplitude_control, scaled_by_amplitude};
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_chaos as dsp;
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_node::{
    AudioInputs, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param, ParamValue};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::{Amplitude, Losses, Quantity};

/// The frames between two reads of the coefficients.
const GRID: usize = 16;

/// The most coefficients a system has: the three of a flow and its step.
const COEFFICIENTS: usize = 4;

/// The knobs for the numbers inside a [`Chaos`] node's rule, one variant for each [`ChaosSystem`].
///
/// Each has a control input that adds to it. The sum is kept in the range of the knob's type.
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub enum ChaosCoefficients {
    /// Of the logistic map.
    Logistic {
        /// The rate `r`. Low values come to rest, and values near 4 are chaotic.
        rate: Param<dsp::LogisticRate>,
    },
    /// Of the Henon map.
    Henon {
        /// The number `a` of the map.
        a: Param<dsp::HenonA>,
        /// The number `b` of the map.
        b: Param<dsp::HenonB>,
    },
    /// Of the Lorenz system.
    Lorenz {
        /// The coefficient `sigma`.
        sigma: Param<dsp::Coefficient>,
        /// The coefficient `rho`.
        rho: Param<dsp::Coefficient>,
        /// The coefficient `beta`.
        beta: Param<dsp::Coefficient>,
        /// The size of the step taken each sample. Larger moves faster, which sounds higher.
        step: Param<dsp::StepSize>,
    },
    /// Of the Rossler system.
    Rossler {
        /// The coefficient `a`.
        a: Param<dsp::Coefficient>,
        /// The coefficient `b`.
        b: Param<dsp::Coefficient>,
        /// The coefficient `c`.
        c: Param<dsp::Coefficient>,
        /// The size of the step taken each sample. Larger moves faster, which sounds higher.
        step: Param<dsp::StepSize>,
    },
}

/// The knobs of a [`Chaos`] node, and the counts it reports.
///
/// Clones are the same knobs and counts, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct ChaosControls {
    /// The height of the output as a plain factor. A control input moves it in decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// The numbers of the system the node was made with.
    pub coefficients: ChaosCoefficients,
    /// What the node reports.
    #[controls(skip)]
    pub readings: ChaosReadings,
}

/// What has gone wrong in a [`Chaos`] node, as counts.
///
/// Clones share the counts.
#[derive(Clone, Debug)]
pub struct ChaosReadings {
    /// Counts since the node was made. They only grow.
    ///
    /// `refused` counts changes of the coefficients that were not applied. `lost` counts the times
    /// the values ran away and were put back at the start.
    pub losses: SharedCounter<Losses>,
}

/// The rule a [`Chaos`] node follows, and the values it starts from.
///
/// There are two kinds. A *map* gives the next value from this one, one step per sample, and sounds
/// rough. A *flow* describes how values change over time and moves in small steps, and sounds
/// smooth.
///
/// # Examples
///
/// Each constructor picks the usual start:
///
/// ```
/// use tutti_nodes_oscillator::{ChaosSystem, HenonA, HenonB, LogisticRate, Lorenz, Rossler, StepSize};
///
/// let noisy = ChaosSystem::logistic(LogisticRate::new(3.9).unwrap());
/// let rough = ChaosSystem::henon(HenonA::new(1.4).unwrap(), HenonB::new(0.3).unwrap());
/// let smooth = ChaosSystem::lorenz(Lorenz::classical(), StepSize::new(0.01).unwrap());
/// let wobble = ChaosSystem::rossler(Rossler::classical(), StepSize::new(0.05).unwrap());
/// assert!(matches!(noisy, ChaosSystem::Logistic { start, .. } if start == 0.3));
/// # let _ = (rough, smooth, wobble);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ChaosSystem {
    /// The logistic map, a rule with one number.
    Logistic {
        /// The map.
        map: dsp::Logistic,
        /// The first value, between 0 and 1, not including them.
        start: f64,
    },
    /// The Henon map, a rule with two numbers.
    Henon {
        /// The map.
        map: dsp::Henon,
        /// The first values, `(x, y)`.
        start: [f64; 2],
    },
    /// The Lorenz system, a flow that circles two points and jumps between them.
    Lorenz {
        /// The flow.
        flow: dsp::Lorenz,
        /// How far the flow moves each sample, in its own time.
        step: dsp::StepSize,
        /// The first values, `(x, y, z)`.
        start: [f64; 3],
    },
    /// The Rossler system, a flow that circles one point, with sudden leaps.
    Rossler {
        /// The flow.
        flow: dsp::Rossler,
        /// How far the flow moves each sample, in its own time.
        step: dsp::StepSize,
        /// The first values, `(x, y, z)`.
        start: [f64; 3],
    },
}

impl ChaosSystem {
    /// Returns the logistic map at `rate`, starting from 0.3.
    ///
    /// See [`ChaosSystem`] for an example.
    #[must_use]
    pub const fn logistic(rate: dsp::LogisticRate) -> Self {
        Self::Logistic {
            map: dsp::Logistic::new(rate),
            start: 0.3,
        }
    }

    /// Returns the Henon map with the numbers `a` and `b`, starting from the origin.
    ///
    /// See [`ChaosSystem`] for an example.
    #[must_use]
    pub const fn henon(a: dsp::HenonA, b: dsp::HenonB) -> Self {
        Self::Henon {
            map: dsp::Henon::new(a, b),
            start: [0.0, 0.0],
        }
    }

    /// Returns the Lorenz system `flow`, moved by `step` each sample, starting from `(1, 1, 1)`.
    ///
    /// See [`ChaosSystem`] for an example.
    #[must_use]
    pub const fn lorenz(flow: dsp::Lorenz, step: dsp::StepSize) -> Self {
        Self::Lorenz {
            flow,
            step,
            start: [1.0, 1.0, 1.0],
        }
    }

    /// Returns the Rossler system `flow`, moved by `step` each sample, starting from `(1, 1, 1)`.
    ///
    /// See [`ChaosSystem`] for an example.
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

/// Adds the control input of the logistic rate to `ports`: `cell` moved linearly and kept in the
/// range of its type.
fn rate_input(ports: &mut Ports, cell: &Param<dsp::LogisticRate>) -> Control<dsp::LogisticRate> {
    let range = dsp::LogisticRate::MIN..=dsp::LogisticRate::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of the Henon map's `a` to `ports`: `cell` moved linearly and kept in the
/// range of its type.
fn henon_a_input(ports: &mut Ports, cell: &Param<dsp::HenonA>) -> Control<dsp::HenonA> {
    let range = dsp::HenonA::MIN..=dsp::HenonA::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of the Henon map's `b` to `ports`: `cell` moved linearly and kept in the
/// range of its type.
fn henon_b_input(ports: &mut Ports, cell: &Param<dsp::HenonB>) -> Control<dsp::HenonB> {
    let range = dsp::HenonB::MIN..=dsp::HenonB::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of a coefficient of a flow to `ports`: `cell` moved linearly and kept in
/// the range of its type.
fn coefficient_input(
    ports: &mut Ports,
    cell: &Param<dsp::Coefficient>,
) -> Control<dsp::Coefficient> {
    let range = dsp::Coefficient::MIN..=dsp::Coefficient::MAX;
    Control::declare(ports, cell.clone(), Offset::Linear, range)
}

/// Adds the control input of the step of a flow to `ports`: `cell` moved linearly and kept in the
/// range of its type.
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
    losses: SharedCounterWriter<Losses>,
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

/// Sound from a rule that looks random but never is: *chaos*.
///
/// The same start always gives the same output, yet a tiny change of a number soon gives another.
/// Use it as a strange noise, or move its numbers while it plays. A [`ChaosSystem`] picks the rule.
///
/// The node has no frequency knob. The rule takes one step per sample, and its own numbers (and a
/// flow's step) set how fast the output moves. For ordinary hiss use [`Noise`](crate::Noise).
///
/// # Examples
///
/// At a rate of 2.5 the logistic map is not chaotic: it comes to rest at 0.6, which the node
/// outputs as `2 * 0.6 - 1 = 0.2`.
///
/// ```
/// use tutti_nodes_oscillator::{Chaos, ChaosSystem, LogisticRate};
/// use tutti_units::Amplitude;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let system = ChaosSystem::logistic(LogisticRate::new(2.5).unwrap());
/// let (mut chaos, knobs) = Chaos::<f32>::new(system, Amplitude::UNITY).unwrap();
///
/// let mut rig = NodeRig::prepare(&mut chaos, RenderConfig::default())?;
/// let [_amplitude, _rate] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(256), start)?;
///
/// assert!((rig.audio_output(out).plane(0)[255] - 0.2).abs() < 1e-5);
/// assert_eq!(knobs.readings.losses.get(), Default::default()); // nothing went wrong
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the amplitude control input, mono: decibels |
/// | audio inputs 1 and up | one control input per number of the system, mono: added to it |
/// | audio output 0 | the output, mono |
///
/// The number inputs follow the order of the fields of the [`ChaosCoefficients`] variant.
///
/// # The output
///
/// Before the amplitude it stays from -1 to 1: `2x - 1` for the logistic map, and the first value
/// scaled into that range for the others. A value that runs away is put back at the start and
/// counted in [`ChaosReadings`], so the output is always finite.
///
/// The same system, start and changes give the same samples, however the sound is cut into blocks.
///
/// # Changing the numbers while it plays
///
/// The numbers are read every 16 samples, counted from the first sample the graph plays. The rule
/// carries on from where it is, so the output does not jump at a change.
///
/// A change that would leave the start outside the range the system can handle is not applied, and
/// is counted in [`ChaosReadings`]. Of these systems only Lorenz can do that, through
/// `sigma + rho`.
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. Preparing it again starts the rule over. It rests at an
/// amplitude of zero, as [every source does](crate#latency-and-silence), and the rule waits with
/// it.
#[derive(Debug)]
pub struct Chaos<F: Float> {
    built: Built<F>,
    amplitude: Param<Amplitude>,
    losses: SharedCounterWriter<Losses>,
}

impl<F: Float> Chaos<F> {
    /// Creates a chaos source, its knobs and its counts.
    ///
    /// Returns `None` if the system cannot handle its start: the start is outside the range its
    /// values stay in.
    ///
    /// # Examples
    ///
    /// A logistic map must start between 0 and 1:
    ///
    /// ```
    /// use tutti_nodes_oscillator::{Chaos, ChaosSystem, LogisticRate};
    /// use tutti_units::Amplitude;
    ///
    /// let rate = LogisticRate::new(3.9).unwrap();
    /// let mut system = ChaosSystem::logistic(rate);
    /// assert!(Chaos::<f32>::new(system, Amplitude::UNITY).is_some());
    ///
    /// if let ChaosSystem::Logistic { start, .. } = &mut system {
    ///     *start = 2.0;
    /// }
    /// assert!(Chaos::<f32>::new(system, Amplitude::UNITY).is_none());
    /// ```
    #[must_use]
    pub fn new(system: ChaosSystem, amplitude: Amplitude) -> Option<(Self, ChaosControls)> {
        let built = Built::new(system)?;
        let (losses_writer, losses) = shared_counter();
        let controls = ChaosControls {
            amplitude: Param::new(amplitude),
            coefficients: built.cells(),
            readings: ChaosReadings { losses },
        };
        let node = Self {
            built,
            amplitude: controls.amplitude.clone(),
            losses: losses_writer,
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
        let amplitude = amplitude_control(&mut ports, self.amplitude.clone());
        let steered = self.built.steered(&mut ports);
        let out = ports.audio_output(ChannelMap::MONO);
        let mut orbit = Orbit {
            steered,
            // No coefficient is NaN, so the first aim is made.
            designed: DesignedValues::new([f64::NAN; COEFFICIENTS]),
            resets: 0,
            losses: self.losses.clone(),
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
