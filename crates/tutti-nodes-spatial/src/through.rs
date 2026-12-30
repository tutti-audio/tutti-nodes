//! The processor of a node with one signal input, one output and no control: a memoryless dsp
//! run over every block that has sound.

use tutti_buffers::{Block, BlockMismatch, Float};
use tutti_graph_controls::run_range;
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInput, AudioOutput, Io, Processor};
use tutti_units::{Latency, Tail};

/// A memoryless dsp over a block.
pub(crate) trait Apply<F: Float>: Send {
    /// Writes the block's output from its input.
    fn apply(&self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch>;
}

/// The processor of `A` from `signal` into `out`.
pub(crate) struct Through<A> {
    apply: A,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<A> Through<A> {
    /// The processor of `signal` into `out`.
    pub(crate) fn new(apply: A, signal: AudioInput, out: AudioOutput) -> Self {
        Self {
            apply,
            idle: Idle::new(Latency::ZERO, Tail::None),
            signal,
            out,
        }
    }
}

impl<F: Float, A: Apply<F>> Processor<F> for Through<A> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            if quiet {
                // A silent input is silence in every output, and +0.0 in each sample: a flip of
                // zeros would write -0.0.
                output.silence();
            } else {
                run_range(&input, &mut output, 0..frames.get(), |block| {
                    self.apply.apply(block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
