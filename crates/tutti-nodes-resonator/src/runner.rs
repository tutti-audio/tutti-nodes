//! What every node of this crate shares: one signal driven through a dsp resonator in place, the
//! grid its cells are read on and the idle report.

use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, Float};
use tutti_graph_controls::{Grid, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor};
use tutti_units::{Latency, Samples, Seconds, Tail};

/// The number of samples between two readings of the knobs.
///
/// The nodes read them at every sample that is a multiple of this, counted from the first sample
/// the graph plays.
pub const GRID: usize = 16;

/// The longest decay time the decay knob is read as: 60 s.
pub const MAX_DECAY: Seconds = Seconds::new(60.0);

/// A dsp resonator with its controls.
pub(crate) trait Resonator<F: Float>: Send + 'static {
    /// Whether every control input is silent in this block.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// Reads the controls, at `at` (the inputs and a frame of the block) or, with `None`, from
    /// the cells alone, and moves the dsp to them if they changed.
    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>);

    /// Moves on over `frames` frames the node was not called for.
    fn advance(&mut self, _frames: Samples) {}

    /// Filters `block`, the frames `range` of the call, in place.
    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch>;

    /// How long the resonator rings after its input stops, to [`Idle::FLOOR`].
    fn tail(&self) -> Tail;

    /// Whether silent input gives exactly 0 out forever.
    fn is_at_rest(&self) -> bool {
        false
    }

    /// Whether it is still moving to the values it was last given.
    fn is_ramping(&self) -> bool;

    /// Returns the state to silence.
    fn reset(&mut self);
}

/// The processor of a node that is one signal input, its control inputs and one signal output.
pub(crate) struct Runner<R> {
    resonator: R,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<R> Runner<R> {
    pub(crate) fn new(resonator: R, signal: AudioInput, out: AudioOutput) -> Self {
        Self {
            resonator,
            idle: Idle::new(Latency::ZERO, Tail::Unknown),
            signal,
            out,
        }
    }
}

impl<F: Float, R: Resonator<F>> Processor<F> for Runner<R> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells before the frames it was not there for
        // move the resonator on.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self.idle.start_block(first, frames);
        if adding {
            // The cells alone: a control input is read from the next point of the grid on.
            self.resonator.aim(None);
        }
        // The frames skipped move the resonator on, before a woken node reads a cell.
        self.resonator.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.resonator.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    self.resonator.aim(Some((&inputs, cell.range.start)));
                }
                let range = cell.range;
                run_range(&input, &mut output, range.clone(), |block| {
                    self.resonator.process(&inputs, range, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.resonator.tail());
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.resonator,
            R::is_at_rest,
            // A reset would end a glide.
            |resonator| {
                if !resonator.is_ramping() {
                    resonator.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}
