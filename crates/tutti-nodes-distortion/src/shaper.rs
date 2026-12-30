//! The processor of a circuit aimed by controls on [`GRID`], behind a [`Stage`].

use crate::GRID;
use crate::stage::Stage;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioInputs, AudioOutput, Declaration, Io, PrepareContext, PrepareError, Processor,
};
use tutti_param::ParamValue;
use tutti_units::{Latency, Quantity, Samples, Tail};

/// A dsp circuit aimed by `N` controls.
pub(crate) trait Circuit<F: Float, const N: usize>: Send + 'static {
    /// Whether the tail moves with the controls: then it is read again in each quiet block, and
    /// otherwise once, at `prepare`.
    const TAIL_MOVES: bool;

    /// Aims the circuit at `values`, one for each control, in the order of its [`Cells`].
    fn retarget(&mut self, values: [f64; N]);

    /// Takes the circuit to its aim at once.
    fn jump_to_target(&mut self);

    /// Moves the circuit on by `frames` frames of its rate that it is not called for.
    fn advance(&mut self, frames: Samples);

    /// Runs `block` through the circuit.
    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch>;

    /// Clears the circuit's state, unless a ramp is under way: a reset would end it, and the
    /// circuit would be at its aim when the sound comes back.
    fn reset(&mut self);

    /// The ring-out down to [`Idle::FLOOR`], in frames of its rate.
    fn tail(&self) -> Tail;

    /// The delay, in frames of its rate.
    fn latency(&self) -> Latency;
}

/// The `N` controls of a circuit.
pub(crate) trait Cells<F: Float, const N: usize>: Send + 'static {
    /// What the cells hold.
    fn values(&self) -> [f64; N];

    /// What the controls read at `frame` of a block.
    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; N];

    /// Whether every control input is silent.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;
}

impl<F: Float, U: ParamValue + Quantity + Send + Sync + 'static> Cells<F, 1> for Control<U> {
    fn values(&self) -> [f64; 1] {
        [self.value()]
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.value_at(inputs, frame)]
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        Control::is_silent(self, inputs)
    }
}

impl<F, A, B> Cells<F, 2> for (Control<A>, Control<B>)
where
    F: Float,
    A: ParamValue + Quantity + Send + Sync + 'static,
    B: ParamValue + Quantity + Send + Sync + 'static,
{
    fn values(&self) -> [f64; 2] {
        [self.0.value(), self.1.value()]
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 2] {
        [
            self.0.value_at(inputs, frame),
            self.1.value_at(inputs, frame),
        ]
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.0.is_silent(inputs) && self.1.is_silent(inputs)
    }
}

/// The ports and the processor of a node that runs a circuit over `map`, raised by
/// `oversampling`.
///
/// The ports are the signal, the control inputs `declare` adds, and the output. `circuit` makes
/// the circuit for the stage it runs behind; it starts at what the cells hold.
///
/// # Errors
///
/// [`PrepareError::Failed`] as [`Stage::new`] gives it.
pub(crate) fn prepare<F, C, K, const N: usize>(
    cx: &mut PrepareContext<'_>,
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    declare: impl FnOnce(&mut Ports, &Stage<F>) -> K,
    circuit: impl FnOnce(&Stage<F>) -> C,
) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError>
where
    F: Float,
    C: Circuit<F, N>,
    K: Cells<F, N>,
{
    let config = cx.config();
    let stage = Stage::<F>::new(
        oversampling,
        config.sample_rate(),
        map.channels(),
        config.max_block(),
    )?;
    let mut ports = Ports::new();
    let signal = ports.audio_input(map);
    let cells = declare(&mut ports, &stage);
    let out = ports.audio_output(map);
    let designed = cells.values();
    let mut circuit = circuit(&stage);
    circuit.retarget(designed);
    circuit.jump_to_target();
    let latency = stage.latency_with(circuit.latency());
    ports.set_latency(latency);
    let tail = if C::TAIL_MOVES {
        Tail::Unknown
    } else {
        stage.graph_rate_tail(circuit.tail())
    };
    let processor = Shaper {
        circuit,
        stage,
        designed: DesignedValues::new(designed),
        idle: Idle::new(latency, tail),
        signal,
        cells,
        out,
    };
    Ok(ports.finish(processor))
}

struct Shaper<F: Float, C, K, const N: usize> {
    circuit: C,
    stage: Stage<F>,
    designed: DesignedValues<N>,
    idle: Idle,
    signal: AudioInput,
    cells: K,
    out: AudioOutput,
}

impl<F, C, K, const N: usize> Processor<F> for Shaper<F, C, K, N>
where
    F: Float,
    C: Circuit<F, N>,
    K: Cells<F, N>,
{
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self
            .stage
            .runner_frames(self.idle.start_block(first, frames));
        if adding {
            let values = self.cells.values();
            if self.designed.update(values) {
                self.circuit.retarget(values);
            }
            self.circuit.jump_to_target();
        }
        // The frames skipped move the ramps and the chunks on, before a woken node reads a cell.
        self.circuit.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.cells.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let values = self.cells.values_at(&inputs, start);
                    if self.designed.update(values) {
                        self.circuit.retarget(values);
                    }
                }
                let circuit = &mut self.circuit;
                self.stage.run(&input, &mut output, cell.range, |block| {
                    circuit.process(block)
                });
            }
        }
        if C::TAIL_MOVES && quiet {
            self.idle
                .set_tail(self.stage.graph_rate_tail(self.circuit.tail()));
        }
        if self.idle.rest(quiet, frames, || {
            self.circuit.reset();
            self.stage.reset();
        }) {
            io.report_idle();
        }
    }
}
