//! The rate a nonlinear runner works at: the input as it is, or between the up- and down-sampling
//! halves of the half-band oversampler of `tutti-dsp-fir`.

use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, Float, MaxBlock, Planes, PlanesMut};
use tutti_dsp_fir::{Oversampler, Oversampling, OversamplingFactor};
use tutti_graph_node::PrepareError;
use tutti_nodes_control::run_range;
use tutti_units::{Latency, SampleRate, Samples, Tail};

/// How a runner is fed: at the graph's rate, or at a multiple of it.
pub(crate) struct Stage<F: Float> {
    oversampler: Option<Oversampler<F>>,
    factor: Option<OversamplingFactor>,
    rate: SampleRate,
}

impl<F: Float> Stage<F> {
    /// The stage of `width` channels for blocks of at most `max_block` frames at `rate`, raised by
    /// `factor` (`None`: not raised).
    ///
    /// # Errors
    ///
    /// [`PrepareError::Failed`] when the half-band filters cannot be designed at `rate`.
    pub(crate) fn new(
        factor: Option<OversamplingFactor>,
        rate: SampleRate,
        width: ChannelCount,
        max_block: MaxBlock,
    ) -> Result<Self, PrepareError> {
        let Some(factor) = factor else {
            return Ok(Self {
                oversampler: None,
                factor: None,
                rate,
            });
        };
        let plan = Oversampling::new(factor)
            .plan(rate)
            .map_err(PrepareError::failed)?;
        Ok(Self {
            rate: plan.high_rate(),
            oversampler: Some(plan.oversampler(width, max_block)),
            factor: Some(factor),
        })
    }

    /// The rate a runner behind this stage runs at.
    pub(crate) fn rate(&self) -> SampleRate {
        self.rate
    }

    /// The frames of the runner's rate in a frame of the graph's.
    pub(crate) fn times(&self) -> usize {
        self.factor.map_or(1, OversamplingFactor::get)
    }

    /// The frames of the runner's rate in `frames` frames of the graph's: exactly
    /// [`times`](Self::times) for each, as [`run`](Self::run) feeds the runner.
    pub(crate) fn runner_frames(&self, frames: Samples) -> Samples {
        Samples::new(frames.get().saturating_mul(self.times()))
    }

    /// The factor, for the figures the dsp states per factor.
    pub(crate) fn factor(&self) -> Option<OversamplingFactor> {
        self.factor
    }

    /// The delay of the round trip, in frames of the graph's rate.
    pub(crate) fn latency(&self) -> Samples {
        self.oversampler
            .as_ref()
            .map_or(Samples::ZERO, |o| o.latency().get())
    }

    /// The frames of the graph's rate that a ring-out of `tail` frames of the runner's rate lasts
    /// behind this stage: the runner's tail, rounded up, and the round trip's own ring.
    pub(crate) fn graph_rate_tail(&self, tail: Tail) -> Tail {
        let ring = self
            .oversampler
            .as_ref()
            .map_or(Tail::None, |o| o.plan().tail());
        let own = ring.samples().map_or(0, Samples::get);
        match tail {
            Tail::None => ring,
            Tail::Finite(frames) => Tail::Finite(Samples::new(
                frames.get().div_ceil(self.times()).saturating_add(own),
            )),
            Tail::Unbounded => Tail::Unbounded,
            _ => Tail::Unknown,
        }
    }

    /// `latency` and the stage's own delay added, as the node declares them.
    pub(crate) fn latency_with(&self, runner: Latency) -> Latency {
        let frames = self.latency().get().saturating_add(runner.get().get());
        Latency::new(Samples::new(frames)).unwrap_or(Latency::MAX)
    }

    /// Clears the delay lines of the half-bands.
    pub(crate) fn reset(&mut self) {
        if let Some(oversampler) = &mut self.oversampler {
            oversampler.reset();
        }
    }

    /// Runs `process` over `range` of the frames of `input`, into `output`: `process` gets a block
    /// of the runner's rate (`times` frames for each frame of `range`). A range that cannot be
    /// processed is written as silence.
    pub(crate) fn run(
        &mut self,
        input: &Planes<'_, F>,
        output: &mut PlanesMut<'_, F>,
        range: Range<usize>,
        process: impl FnOnce(&mut Block<'_, F>) -> Result<(), BlockMismatch>,
    ) {
        let Some(oversampler) = &mut self.oversampler else {
            run_range(input, output, range, process);
            return;
        };
        let clean = (0..input.channels().count())
            .all(|c| input.plane(c)[range.clone()].iter().all(|x| x.is_finite()));
        let up = oversampler.upsample(&input.slice(range.clone())).is_ok();
        let shaped = up && {
            let (high, processed) = oversampler.oversampled();
            Block::new(high, processed).is_ok_and(|mut block| process(&mut block).is_ok())
        };
        let done = shaped
            && oversampler
                .downsample(&mut output.slice_mut(range.clone()))
                .is_ok();
        if !done {
            output.slice_mut(range).silence();
        }
        // The half-bands keep their input for as many frames as they are long: a block that had a
        // NaN or an infinity is passed on, and the next one starts from rest.
        if !clean {
            oversampler.reset();
        }
    }
}
