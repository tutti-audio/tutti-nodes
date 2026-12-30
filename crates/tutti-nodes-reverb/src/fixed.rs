//! The processor of a reverb node with no control: a filter of a fixed set of taps.

use tutti_buffers::{Block, BlockMismatch, Float};
use tutti_dsp_reverb::{Decorrelator, EarlyReflections};
use tutti_graph_controls::run_range;
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInput, AudioOutput, Io, Processor};
use tutti_units::{Latency, Samples, Tail};

/// A runner of a fixed set of taps: what the processor asks of the dsp type.
pub(crate) trait Taps<F: Float>: Send {
    /// Runs the block.
    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch>;
    /// The ring-out: the last tap, exactly.
    fn tail(&self) -> Tail;
    /// Clears the line.
    fn reset(&mut self);
}

impl<F: Float> Taps<F> for EarlyReflections<F> {
    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }

    fn tail(&self) -> Tail {
        EarlyReflections::tail(self, Idle::FLOOR)
    }

    fn reset(&mut self) {
        EarlyReflections::reset(self);
    }
}

impl<F: Float> Taps<F> for Decorrelator<F> {
    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }

    fn tail(&self) -> Tail {
        Decorrelator::tail(self, Idle::FLOOR)
    }

    fn reset(&mut self) {
        Decorrelator::reset(self);
    }
}

/// A signal through a runner of taps, and the idle rule over its tail.
pub(crate) struct Fixed<T> {
    taps: T,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<T> Fixed<T> {
    pub(crate) fn new<F: Float>(taps: T, signal: AudioInput, out: AudioOutput) -> Self
    where
        T: Taps<F>,
    {
        let tail = taps.tail();
        Self {
            taps,
            idle: Idle::new(Latency::ZERO, tail),
            signal,
            out,
        }
    }
}

impl<F: Float, T: Taps<F>> Processor<F> for Fixed<T> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let quiet;
        let clean;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal);
            let input = inputs.get(self.signal);
            clean =
                (0..input.channels().count()).all(|c| input.plane(c).iter().all(|x| x.is_finite()));
            let mut output = outputs.get_mut(self.out);
            run_range(&input, &mut output, 0..frames.get(), |block| {
                self.taps.run(block)
            });
        }
        // The line keeps its input for as long as its longest tap, so a block that had a NaN or an
        // infinity is passed on and the line is cleared after it.
        if !clean {
            self.taps.reset();
        }
        let taps = &mut self.taps;
        if self
            .idle
            .rest(quiet, Samples::new(frames.get()), || taps.reset())
        {
            io.report_idle();
        }
    }
}
