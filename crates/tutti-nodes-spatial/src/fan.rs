//! A mono signal sent to several outputs, each at a gain that glides to its target.

use tutti_buffers::{Block, BlockMismatch, ChannelCount, Float};
use tutti_dsp_interpolation::Ramp;
use tutti_nodes_effect::StatefulProcessor;
use tutti_units::{Db, Latency, Samples, Tail};

use crate::steer::GRID;

/// One gain for each output, each moving in a straight line to its target in [`GRID`] frames.
#[doc(hidden)]
#[derive(Debug)]
pub struct Fan {
    ramps: Vec<Ramp<f64>>,
}

impl Fan {
    /// A fan at rest on `gains`, one per output.
    pub(crate) fn new(gains: &[f64]) -> Self {
        Self {
            ramps: gains.iter().map(|&gain| Ramp::new(gain)).collect(),
        }
    }

    /// Aims every gain at the gain of `gains` at its position; a gain `gains` lacks keeps its aim.
    pub(crate) fn aim(&mut self, gains: &[f64]) {
        for (ramp, &gain) in self.ramps.iter_mut().zip(gains) {
            ramp.retarget_in(gain, Samples::new(GRID));
        }
    }

    /// Takes every gain to its aim at once.
    pub(crate) fn jump(&mut self) {
        for ramp in &mut self.ramps {
            ramp.jump_to_target();
        }
    }

    /// Moves every gain on by `frames` frames without writing them.
    pub(crate) fn advance(&mut self, frames: Samples) {
        for ramp in &mut self.ramps {
            ramp.advance(frames);
        }
    }

    /// Writes output `c` as the block's mono input times gain `c`.
    pub(crate) fn process<F: Float>(
        &mut self,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        block.check_channels(ChannelCount::MONO, ChannelCount::clamped(self.ramps.len()))?;
        let frames = block.frames();
        let (input, mut output) = block.split();
        let x = input.plane(0);
        for (c, ramp) in self.ramps.iter_mut().enumerate() {
            let gain = ramp.block(frames);
            let moving = gain.blended().get();
            let steady = F::from_design(gain.target());
            let out = output.plane_mut(c);
            let ramped = moving.min(out.len()).min(x.len());
            let (out_ramped, out_steady) = out.split_at_mut(ramped);
            let (x_ramped, x_steady) = x.split_at(ramped);
            for (frame, (y, &x)) in out_ramped.iter_mut().zip(x_ramped).enumerate() {
                *y = x * F::from_design(gain.value_at(frame));
            }
            for (y, &x) in out_steady.iter_mut().zip(x_steady) {
                *y = x * steady;
            }
        }
        Ok(())
    }
}

/// Gains remember nothing but their ramps.
impl StatefulProcessor for Fan {
    fn latency(&self) -> Latency {
        Latency::ZERO
    }

    fn tail(&self, _: Db) -> Tail {
        Tail::None
    }

    fn is_ramping(&self) -> bool {
        self.ramps.iter().any(StatefulProcessor::is_ramping)
    }

    fn jump_to_target(&mut self) {
        self.jump();
    }

    fn is_at_rest(&self) -> bool {
        true
    }

    fn advance(&mut self, frames: Samples) {
        Fan::advance(self, frames);
    }

    fn reset(&mut self) {
        self.jump();
    }
}
