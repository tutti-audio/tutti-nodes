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
    /// Whether a write to a cell wakes the node ([`Ports::finish`](tutti_nodes_control::Ports)).
    /// Its dsp then has an [`advance`](Self::advance), which lands its glide exactly on the aim.
    /// The ambisonic dsps' glide does not: arrived by being run through or advanced over, it gives
    /// `from + (to - from)`, a rounding away from `to`, where a jump gives `to`, so a node first
    /// called mid-stream would differ from one called from frame 0. Their nodes are not woken: they
    /// jump to the cells' values in the first call after a skip, and report only once arrived.
    const WAKES: bool = true;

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

    /// How long the output rings after the input stops, to 120 dB down.
    fn tail(&self) -> Tail {
        Tail::None
    }

    /// Clears what the dsp remembers of its input.
    fn clear(&mut self) {}

    /// Moves the dsp on by `frames` frames of silence it was not called for, from a state that is
    /// cleared or keeps nothing of its input: its glide, and any count of frames, are where those
    /// frames would leave them.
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
    /// Aims the dsp at its cells' values and takes it there at once.
    fn take_cells<F: Float>(&mut self)
    where
        S: Steer<F, N>,
    {
        let values = self.steer.values();
        if self.aimed.moved(values) {
            self.steer.aim(values);
        }
        self.steer.jump();
        self.since = GRID;
    }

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
        // A node first called past graph frame 0. Asked before `skipped`, which counts the call.
        let adding = self.idle.is_first() && first.get() > 0;
        if adding {
            // The frames before the node was there ran on silent control inputs, at the cells'
            // values: the dsp is taken there before it moves on over them, and reads its inputs at
            // the points of the grid like a dsp that was called for them.
            self.take_cells();
        }
        // Before a cell is read: the dsp moves on by the frames skipped on the values it had, so a
        // write that woke the node starts its glide where a node called all along starts it.
        let skipped = self.idle.skipped(first, frames);
        let resumed = !S::WAKES && self.idle.resumed();
        self.steer.advance(skipped);
        if resumed {
            // The dsp of a node a write does not wake is taken to its cells after a skip.
            self.take_cells();
        }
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
        // A glide in flight does not keep a woken node awake: `advance` moves it on over the
        // frames skipped.
        let arrived = S::WAKES || self.since >= GRID;
        if self
            .idle
            .rest(quiet && arrived, frames, || self.steer.clear())
        {
            io.report_idle();
        }
    }
}
