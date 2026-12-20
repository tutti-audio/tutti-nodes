//! What the nodes that run one dsp processor over the signal share: the aim of the design, the
//! grid it is retargeted on and the idle report.

use crate::design::GRID;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, Float};
use tutti_dsp_section::{Filter, Section};
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor};
use tutti_nodes_control::{Aimed, Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_units::{Latency, SampleRate, Samples, Tail};

/// The dsp processor a [`Runner`] drives: it filters a block, moves to a new design over
/// [`GRID`] frames and rings out.
pub(crate) trait Engine<F: Float>: Send {
    /// What the controls design.
    type Design;

    /// Moves to `design` over [`GRID`] frames, keeping the state.
    fn retarget(&mut self, design: Self::Design);

    /// Arrives at the design being moved to at once.
    fn jump_to_target(&mut self);

    /// Returns the state to silence.
    fn reset(&mut self);

    /// How long the engine rings after its input stops, to [`Idle::FLOOR`].
    fn tail(&self) -> Tail;

    /// The latency.
    fn latency(&self) -> Latency;

    /// Filters `block`.
    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch>;
}

/// A dsp `Filter` of a section is an engine.
impl<F: Float, S: Section<Sample = F, State: Send> + Send> Engine<F> for Filter<S> {
    type Design = S;

    fn retarget(&mut self, design: S) {
        Filter::retarget(self, design);
    }

    fn jump_to_target(&mut self) {
        Filter::jump_to_target(self);
    }

    fn reset(&mut self) {
        Filter::reset(self);
    }

    fn tail(&self) -> Tail {
        Filter::tail(self, Idle::FLOOR)
    }

    fn latency(&self) -> Latency {
        Filter::latency(self)
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        Filter::process(self, block)
    }
}

/// The filter of `width` channels that starts at `initial`, or at the identity when the dsp refused
/// the design of the controls' values.
pub(crate) fn section_engine<S: Section>(initial: Option<S>, width: ChannelCount) -> Filter<S> {
    Filter::new(width, initial.unwrap_or(S::IDENTITY), Samples::new(GRID))
}

/// What a node tells the [`Runner`] about its `N` controls and the engine they design.
pub(crate) trait Aim<F: Float, const N: usize>: Send + 'static {
    /// What the controls design.
    type Design: Send;

    /// The dsp processor.
    type Engine: Engine<F, Design = Self::Design>;

    /// The engine over `width` channels, at `initial` (`None` when the dsp refused the design of
    /// the controls' values).
    fn engine(&self, initial: Option<Self::Design>, width: ChannelCount) -> Self::Engine;

    /// Whether every control input is silent in this block.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// The value of each control at `frame` of the block, clamped to the control's range.
    fn at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; N];

    /// The value of each control with its inputs silent.
    fn values(&self) -> [f64; N];

    /// The design for `values`, or `None` when the dsp refuses them (the engine then keeps its
    /// target).
    fn design(&self, values: [f64; N], rate: SampleRate) -> Option<Self::Design>;
}

/// The processor of a node that is one signal input, its control inputs and one signal output
/// over a dsp [`Engine`].
pub(crate) struct Runner<F: Float, A: Aim<F, N>, const N: usize> {
    aim: A,
    rate: SampleRate,
    engine: A::Engine,
    aimed: Aimed<N>,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<F: Float, A: Aim<F, N>, const N: usize> Runner<F, A, N> {
    /// A runner whose engine starts at the design of the controls' values, over `width` channels.
    pub(crate) fn new(
        aim: A,
        rate: SampleRate,
        width: ChannelCount,
        signal: AudioInput,
        out: AudioOutput,
    ) -> Self {
        let values = aim.values();
        Self {
            engine: aim.engine(aim.design(values, rate), width),
            aimed: Aimed::new(values),
            idle: Idle::new(Tail::Unknown),
            aim,
            rate,
            signal,
            out,
        }
    }

    /// The latency of the engine.
    pub(crate) fn latency(&self) -> Latency {
        self.engine.latency()
    }
}

impl<F: Float, A: Aim<F, N>, const N: usize> Processor<F> for Runner<F, A, N> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.aim.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped would have run on silent control inputs: the
                    // engine is at the design of the cells' values, and what the controls read at
                    // this frame ramps from there.
                    let rest = self.aim.values();
                    if let Some(design) = self.aim.design(rest, self.rate) {
                        self.engine.retarget(design);
                        self.engine.jump_to_target();
                    }
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = self.aim.at(&inputs, start);
                    if self.aimed.moved(values)
                        && let Some(design) = self.aim.design(values, self.rate)
                    {
                        self.engine.retarget(design);
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    self.engine.process(block)
                });
            }
        }
        // The tail follows the design while the node is still ringing; once it has reported idle
        // it stays idle through the silent calls that follow, whatever the cells do meanwhile, as
        // the skipped calls would.
        if quiet && !resumed {
            self.idle.set_tail(self.engine.tail());
        }
        if self.idle.rest(quiet, frames, || self.engine.reset()) {
            io.report_idle();
        }
    }
}
