//! The processor of a node that multiplies its signal by one gain that ramps to the value of a
//! control.

use crate::weigh::{GRID, accumulate, clear};
use tutti_buffers::Float;
use tutti_dsp_interpolation::Ramp;
use tutti_graph_controls::{Control, ControlInputs, DesignedValues, Grid};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInput, AudioOutput, Io, Processor};
use tutti_param::ParamValue;
use tutti_units::{Latency, Quantity, Samples, Tail};

/// A signal times a gain that moves in a straight line to the amplitude `amplitude` gives for the
/// control, in `steps` frames, from every frame that is a multiple of [`GRID`].
pub(crate) struct Scale<U: ParamValue> {
    control: Control<U>,
    amplitude: fn(f64) -> f64,
    steps: Samples,
    ramp: Ramp<f64>,
    designed: DesignedValues<1>,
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
            designed: DesignedValues::new([value]),
            idle: Idle::new(Latency::ZERO, Tail::None),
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
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        // A node reports only once its ramps have arrived, so the frames skipped move nothing.
        self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let signal_silent = inputs.is_silent(self.signal);
            quiet = signal_silent && self.control.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            let controls = if self.control.is_silent(&inputs) {
                ControlInputs::Silent
            } else {
                ControlInputs::Driven
            };
            for cell in Grid::new(GRID).reads(first, frames, controls) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if at_once {
                    // The cell alone: a control input is read from the next point of the grid on,
                    // as a node called from frame 0 reads it.
                    let value = self.control.value();
                    if self.designed.update([value]) {
                        self.ramp.retarget_in((self.amplitude)(value), self.steps);
                    }
                    self.ramp.jump_to_target();
                }
                if cell.on_grid {
                    let value = self.control.value_at(&inputs, start);
                    if self.designed.update([value]) {
                        self.ramp.retarget_in((self.amplitude)(value), self.steps);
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
