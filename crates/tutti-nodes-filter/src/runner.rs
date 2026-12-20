//! What the filters that run one dsp `Filter` over the signal share: the aim of the design, the
//! grid it is retargeted on and the idle report.

use crate::design::GRID;
use tutti_buffers::Float;
use tutti_dsp_section::{Filter, Section};
use tutti_graph_node::{AudioInput, AudioInputs, AudioOutput, Io, Processor};
use tutti_nodes_control::{Aimed, Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_units::{SampleRate, Samples};

/// What a node tells the [`Runner`] about its `N` controls and the design they make.
pub(crate) trait Aim<F: Float, const N: usize>: Send + 'static {
    /// The section the dsp `Filter` runs.
    type Design: Section<Sample = F, State: Send> + Send;

    /// Whether every control input is silent in this block.
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool;

    /// The value of each control at `frame` of the block, clamped to the control's range.
    fn at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; N];

    /// The value of each control with its inputs silent.
    fn values(&self) -> [f64; N];

    /// The design for `values`, or `None` when the dsp refuses them (the filter then keeps its
    /// target).
    fn design(&self, values: [f64; N], rate: SampleRate) -> Option<Self::Design>;
}

/// The processor of a node that is one signal input, its control inputs and one signal output
/// over a dsp `Filter`.
pub(crate) struct Runner<F: Float, A: Aim<F, N>, const N: usize> {
    aim: A,
    rate: SampleRate,
    filter: Filter<A::Design>,
    aimed: Aimed<N>,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<F: Float, A: Aim<F, N>, const N: usize> Runner<F, A, N> {
    /// A runner whose filter starts at the design of the controls' values, or at the identity when
    /// the dsp refuses them, over `width` channels.
    pub(crate) fn new(
        aim: A,
        rate: SampleRate,
        width: tutti_buffers::ChannelCount,
        signal: AudioInput,
        out: AudioOutput,
    ) -> Self {
        let values = aim.values();
        let initial = aim.design(values, rate).unwrap_or(A::Design::IDENTITY);
        Self {
            filter: Filter::new(width, initial, Samples::new(GRID)),
            aimed: Aimed::new(values),
            idle: Idle::new(tutti_units::Tail::Unknown),
            aim,
            rate,
            signal,
            out,
        }
    }

    /// The latency of the filter.
    pub(crate) fn latency(&self) -> tutti_units::Latency {
        self.filter.latency()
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
                    // filter is at the design of the cells' values, and what the controls read at
                    // this frame ramps from there.
                    let rest = self.aim.values();
                    if let Some(design) = self.aim.design(rest, self.rate) {
                        self.filter.retarget(design);
                        self.filter.jump_to_target();
                    }
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = self.aim.at(&inputs, start);
                    if self.aimed.moved(values)
                        && let Some(design) = self.aim.design(values, self.rate)
                    {
                        self.filter.retarget(design);
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    self.filter.process(block)
                });
            }
        }
        // The tail follows the design while the node is still ringing; once it has reported idle
        // it stays idle through the silent calls that follow, whatever the cells do meanwhile, as
        // the skipped calls would.
        if quiet && !resumed {
            self.idle.set_tail(self.filter.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || self.filter.reset()) {
            io.report_idle();
        }
    }
}
