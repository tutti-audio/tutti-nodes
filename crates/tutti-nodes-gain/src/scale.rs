//! The processor of a node that multiplies its signal by one gain that ramps to the value of a
//! control.

use crate::weigh::{GRID, accumulate, clear};
use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_graph_node::{AudioInput, AudioOutput, Io, Processor};
use tutti_nodes_control::{Aimed, Control, Grid};
use tutti_nodes_idle::Idle;
use tutti_param::ParamValue;
use tutti_units::{Quantity, Samples, Tail};

/// A signal times a gain that moves in a straight line to the amplitude `amplitude` gives for the
/// control, in `steps` frames, from every frame that is a multiple of [`GRID`].
pub(crate) struct Scale<U: ParamValue> {
    control: Control<U>,
    amplitude: fn(f64) -> f64,
    steps: Samples,
    ramp: Ramp<f64>,
    aimed: Aimed<1>,
    idle: Idle,
    signal: AudioInput,
    out: AudioOutput,
}

impl<U: ParamValue + Quantity> Scale<U> {
    /// The processor of `signal` into `out`, at rest at the amplitude of the control's value.
    pub(crate) fn new(
        control: Control<U>,
        amplitude: fn(f64) -> f64,
        steps: Samples,
        signal: AudioInput,
        out: AudioOutput,
    ) -> Self {
        let value = control.value();
        Self {
            ramp: Ramp::new(amplitude(value)),
            aimed: Aimed::new([value]),
            idle: Idle::new(Tail::None),
            control,
            amplitude,
            steps,
            signal,
            out,
        }
    }
}

impl<F: Float, U: ParamValue + Quantity> Processor<F> for Scale<U> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let signal_silent = inputs.is_silent(self.signal);
            quiet = signal_silent && self.control.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let first_after_skip = resumed && start == 0;
                if cell.on_grid || first_after_skip {
                    let value = self.control.at(&inputs, start);
                    if self.aimed.moved([value]) {
                        self.ramp.retarget_in((self.amplitude)(value), self.steps);
                    }
                    if first_after_skip {
                        self.ramp.jump_to_target();
                    }
                }
                let gain = self.ramp.block(Samples::new(cell.range.len()));
                clear(&mut output, cell.range.clone());
                if !signal_silent {
                    accumulate(&mut output, &input, cell.range, &gain);
                }
            }
        }
        if self
            .idle
            .rest(quiet && !self.ramp.is_moving(), frames, || {})
        {
            io.report_idle();
        }
    }
}
