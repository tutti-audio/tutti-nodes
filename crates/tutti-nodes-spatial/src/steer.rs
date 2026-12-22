//! The processor of a node whose dsp is aimed on the grid: it reads the node's controls at each
//! point of the grid, aims the dsp at them when they moved, and runs the dsp over the frames
//! between two points.

use tutti_buffers::{Block, BlockMismatch, Float};
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor};
use tutti_nodes_control::{Aimed, Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_units::{Samples, Tail};

/// The frames between two points at which a node aims its dsp at its controls, and the length of
/// the glide each aim takes.
pub const GRID: usize = 16;

/// A dsp aimed at `N` control values.
pub(crate) trait Steer<F: Float, const N: usize>: Send {
    /// Whether every control input is silent in this block.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// The controls at `frame` of the block, each moved by its control input and kept in its range.
    fn at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; N];

    /// The cells' values, kept in their ranges: the controls with nothing on their inputs.
    fn values(&self) -> [f64; N];

    /// Aims the dsp at `values`.
    fn aim(&mut self, values: [f64; N]);

    /// Takes the dsp to its aim at once.
    fn jump(&mut self);

    /// Runs the dsp over a block.
    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch>;

    /// Whether the dsp has arrived at its aim, `since` frames after the last aim that moved it. A
    /// dsp that glides in [`GRID`] frames has; one that says itself overrides this.
    fn is_arrived(&self, since: usize) -> bool {
        since >= GRID
    }

    /// How long the output rings after the input stops, to 120 dB down.
    fn tail(&self) -> Tail {
        Tail::None
    }

    /// Clears what the dsp remembers of its input.
    fn clear(&mut self) {}

    /// Moves the dsp on by `frames` frames of silence it was not called for: a dsp that counts
    /// frames overrides this.
    fn advance(&mut self, _frames: Samples) {}
}

/// The processor of one signal input, the controls of `S` and one output.
pub(crate) struct Steered<S, const N: usize> {
    steer: S,
    aimed: Aimed<N>,
    idle: Idle,
    /// The frames since the dsp was last aimed at a value that moved.
    since: usize,
    signal: AudioInput,
    out: AudioOutput,
}

impl<S, const N: usize> Steered<S, N> {
    /// The processor of `signal` into `out`, at rest on the controls' values.
    pub(crate) fn new<F: Float>(steer: S, signal: AudioInput, out: AudioOutput) -> Self
    where
        S: Steer<F, N>,
    {
        let aimed = Aimed::new(steer.values());
        Self {
            steer,
            aimed,
            idle: Idle::new(Tail::Unknown),
            since: GRID,
            signal,
            out,
        }
    }
}

impl<F: Float, S: Steer<F, N>, const N: usize> Processor<F> for Steered<S, N> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // Asked before `resumed`, so that a first call past frame 0 is resumed too.
        let skipped = self.idle.skipped(first, frames);
        let resumed = self.idle.resumed();
        self.steer.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let signal_silent = inputs.is_silent(self.signal);
            quiet = signal_silent && self.steer.is_silent(&inputs);
            // What a silent input writes where the dsp has no tail.
            let writes_silence = signal_silent && matches!(self.steer.tail(), Tail::None);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let first_after_skip = resumed && start == 0;
                if first_after_skip {
                    // The calls skipped ran on silent control inputs, at the cells' values: the dsp
                    // is taken there, and reads its inputs at the points of the grid like a dsp
                    // that was called for them.
                    let values = self.steer.values();
                    if self.aimed.moved(values) {
                        self.steer.aim(values);
                    }
                    self.steer.jump();
                    self.since = GRID;
                }
                if cell.on_grid {
                    let values = self.steer.at(&inputs, start);
                    if self.aimed.moved(values) {
                        self.steer.aim(values);
                        self.since = 0;
                    }
                }
                let length = cell.range.len();
                run_range(&input, &mut output, cell.range.clone(), |block| {
                    self.steer.process(block)
                });
                if writes_silence {
                    // The dsp has run, so its glide moved, and a negative gain times a zero has
                    // written -0.0 where the output of a silent input is +0.0.
                    output.slice_mut(cell.range).silence();
                }
                self.since = self.since.saturating_add(length);
            }
        }
        if quiet {
            self.idle.set_tail(self.steer.tail());
        }
        let arrived = self.steer.is_arrived(self.since);
        if self
            .idle
            .rest(quiet && arrived, frames, || self.steer.clear())
        {
            io.report_idle();
        }
    }
}
