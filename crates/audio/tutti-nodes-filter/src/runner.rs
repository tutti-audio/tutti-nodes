//! What the nodes that run one dsp processor over the signal share: the aim of the design, the
//! grid it is retargeted on and the idle report.

use crate::design::GRID;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, Float};
use tutti_dsp_section::{Filter, Section};
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor};
use tutti_nodes_control::{DesignedValues, Grid, run_range};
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

    /// Whether every state the next frame reads is exactly 0, so silent input gives exactly 0 out
    /// for ever. An engine with no such check (a `Filter` of a section) is never at rest and reports
    /// by its tail alone.
    fn is_at_rest(&self) -> bool {
        false
    }

    /// The latency.
    fn latency(&self) -> Latency;

    /// Moves on over `frames` frames of the graph's outputs that the node was not called for, as
    /// silent input does to a state at rest: the ramp to a new design and whatever frames the
    /// engine counts.
    fn advance(&mut self, frames: Samples);

    /// Filters `block`, the frames `frames` of the call. `inputs` are the audio inputs of the call,
    /// which an engine whose control inputs act frame by frame reads over `frames`; the others read
    /// their signal from `block` alone.
    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        frames: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch>;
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

    fn advance(&mut self, frames: Samples) {
        Filter::advance(self, frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _frames: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        Filter::process(self, block)
    }
}

/// The filter of `width` channels that starts at `initial`.
pub(crate) fn section_engine<S: Section>(initial: S, width: ChannelCount) -> Filter<S> {
    Filter::new(width, initial, Samples::new(GRID))
}

/// What a node tells the [`Runner`] about its `N` controls and the engine they design.
pub(crate) trait Aim<F: Float, const N: usize>: Send + 'static {
    /// What the controls design.
    type Design: Send;

    /// The dsp processor.
    type Engine: Engine<F, Design = Self::Design>;

    /// The engine over `width` channels, at the design of the controls' values `initial`.
    fn engine(&self, initial: Self::Design, width: ChannelCount) -> Self::Engine;

    /// Whether every control input is silent in this block.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// The value of each control that the design is aimed at from `frame` of the block, clamped
    /// to the control's range. An aim whose engine takes its control inputs frame by frame answers
    /// the cells alone.
    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; N];

    /// The value of each control with its inputs silent.
    fn values(&self) -> [f64; N];

    /// The design for `values`, which the dsp's clamped forms move into the ranges it takes.
    fn design(&self, values: [f64; N], rate: SampleRate) -> Self::Design;
}

/// The processor of a node that is one signal input, its control inputs and one signal output
/// over a dsp [`Engine`].
pub(crate) struct Runner<F: Float, A: Aim<F, N>, const N: usize> {
    aim: A,
    rate: SampleRate,
    engine: A::Engine,
    designed: DesignedValues<N>,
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
            designed: DesignedValues::new(values),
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
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self.idle.start_block(first, frames);
        if adding {
            // The cells alone: a control input is read from the next point of the grid on.
            let cells = self.aim.values();
            self.engine.retarget(self.aim.design(cells, self.rate));
            self.engine.jump_to_target();
            self.designed = DesignedValues::new(cells);
        }
        // The frames skipped move the engine on, before a woken node reads a cell.
        self.engine.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.aim.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let values = self.aim.values_at(&inputs, start);
                    if self.designed.update(values) {
                        self.engine.retarget(self.aim.design(values, self.rate));
                    }
                }
                let range = cell.range;
                run_range(&input, &mut output, range.clone(), |block| {
                    self.engine.process(&inputs, range, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.engine.tail());
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.engine,
            A::Engine::is_at_rest,
            A::Engine::reset,
        ) {
            io.report_idle();
        }
    }
}
