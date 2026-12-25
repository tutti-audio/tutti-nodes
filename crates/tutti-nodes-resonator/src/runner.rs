//! What every node of this crate shares: one signal driven through a dsp resonator in place, the
//! grid its cells are read on and the idle report.

use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, Float};
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor, RenderConfig};
use tutti_nodes_control::{Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_units::{Amplitude, Frame, Samples, Seconds, Tail};

/// The frames between two reads of the cells: the step of the control grid.
pub const GRID: usize = 16;

/// The longest decay time a decay cell reads as, 60 s.
pub const MAX_DECAY: Seconds = Seconds::new(60.0);

/// The level the stored sound of a resonator is asked against: [`Idle::FLOOR`] as an absolute
/// amplitude of the output, `1e-6` where an output of 1.0 is full scale.
pub(crate) fn floor() -> Amplitude {
    Idle::FLOOR.to_amplitude()
}

/// Runs `filter` over the one channel of `block` in place: the input is copied to the output
/// first.
pub(crate) fn in_place<F: Float>(
    block: &mut Block<'_, F>,
    filter: impl FnOnce(&mut [F]),
) -> Result<(), BlockMismatch> {
    let (input, mut output) = block.split();
    let out = output.plane_mut(0);
    out.copy_from_slice(input.plane(0));
    filter(out);
    Ok(())
}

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

    /// Whether silent input gives exactly 0 out for ever.
    fn is_at_rest(&self) -> bool {
        false
    }

    /// Whether nothing the resonator stores can reach [`floor`] at the output any more, with
    /// nothing more put in: its dsp's `tail_now`. It reads the whole state, so the [`Runner`]
    /// asks it at most once a block.
    fn holds_nothing(&self) -> bool {
        false
    }

    /// Returns the state to silence.
    fn reset(&mut self);

    /// Whether a cell the resonator reads beside its controls has changed since it was read.
    fn wakes(&self) -> bool {
        false
    }
}

/// The processor of a node that is one signal input, its control inputs and one signal output.
pub(crate) struct Runner<R> {
    resonator: R,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
    /// The frames between two asks of [`Resonator::holds_nothing`], on the graph's output frames:
    /// at least the largest block, so a block has one at most.
    period: u64,
    /// The frames of exact zeros the signal input has ended in.
    zeros: u64,
}

impl<R> Runner<R> {
    pub(crate) fn new(
        resonator: R,
        signal: AudioInput,
        out: AudioOutput,
        config: &RenderConfig,
    ) -> Self {
        Self {
            resonator,
            idle: Idle::new(Tail::Unknown),
            signal,
            out,
            period: config.max_block().get().next_multiple_of(GRID) as u64,
            zeros: 0,
        }
    }
}

impl<F: Float, R: Resonator<F>> Processor<F> for Runner<R> {
    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.resonator.wakes()
    }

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
        self.zeros = self.zeros.saturating_add(skipped.get() as u64);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.resonator.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                // The stored sound is asked and dropped at frames of the graph, so that the output
                // does not depend on the cut.
                let at = first.get() + cell.range.start as u64;
                if at.is_multiple_of(self.period)
                    && self.zeros >= GRID as u64
                    && !self.resonator.is_at_rest()
                    && self.resonator.holds_nothing()
                {
                    // At rest from here, which reports idle once the inputs are silent.
                    self.resonator.reset();
                }
                if cell.on_grid {
                    self.resonator.aim(Some((&inputs, cell.range.start)));
                }
                let range = cell.range;
                let driven = &input.plane(0)[range.clone()];
                self.zeros = match driven.iter().rposition(|&x| x != F::ZERO) {
                    Some(last) => (driven.len() - 1 - last) as u64,
                    None => self.zeros.saturating_add(driven.len() as u64),
                };
                run_range(&input, &mut output, range.clone(), |block| {
                    self.resonator.process(&inputs, range, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.resonator.tail());
        }
        if self
            .idle
            .rest_runner(quiet, frames, &mut self.resonator, R::is_at_rest, R::reset)
        {
            io.report_idle();
        }
    }
}
