//! The waveshaper node.

use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{Waveshape, Waveshaper as Shaper, WaveshaperControls as Aim};
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{
    AudioEffect, AudioEffectNode, BlockPart, EffectControls, StatefulProcessor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Drive, Latency, Samples, Tail};

/// The knob of a [`Waveshaper`].
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct WaveshaperControls {
    /// The gain into the curve: 1 is no extra gain. For a staircase curve it is the steps per unit.
    ///
    /// A control input moves it in octaves: +1 doubles it. The node keeps it from 0 to a very large
    /// limit (the drive `WaveshaperControls::MAX_DRIVE` of `tutti-dsp-nonlinear`).
    #[control(Octaves, Aim::MIN_DRIVE..=Aim::MAX_DRIVE, per_frame)]
    pub drive: Param<Drive>,
}

/// A distortion that bends every sample by a curve.
///
/// You pick the curve with a `Waveshape` of `tutti-dsp-nonlinear`: a soft `tanh`, a hard clip, a
/// fold and others. The *drive* sets how hard the signal is pushed into it. At a drive of 1,
/// `Tanh`, `Atan` and `Softsign` leave a quiet signal as it is and round off a loud one toward -1
/// and 1. Silence stays silence.
///
/// The node has no memory of its own, apart from what the curve's antialiasing and oversampling
/// keep.
///
/// # Examples
///
/// `tanh` of 3 times 0.5 is about 0.905:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_nonlinear::{Curve, Waveshape};
/// use tutti_nodes_distortion::Waveshaper;
/// use tutti_units::Drive;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut shaper, knobs) =
///     Waveshaper::<f32>::new(ChannelMap::MONO, Waveshape::new(Curve::Tanh), None);
/// knobs.drive.store(Drive::new(3.0));
///
/// let mut rig = NodeRig::prepare(&mut shaper, RenderConfig::default())?;
/// let [signal, _drive] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.5);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// assert!((rig.audio_output(out).plane(0)[63] - 0.905).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the drive control input, mono: octaves |
/// | audio output 0 | the result, with the signal's channels |
///
/// The drive is read at every sample, so an input can move it at audio speed. A stored value has no
/// glide.
///
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
///
/// # Oversampling
///
/// With a factor the curve runs at that multiple of the sample rate. A filter then removes what is
/// above half the graph's rate before it can alias. That filter passes frequencies up to 0.9 of
/// half the rate and holds the rest 100 dB down.
///
/// # Latency, tail and idle
///
/// The latency is that of the oversampling filter, plus that of the curve's antialiasing order:
/// half a sample at the first order, reported as 1 without oversampling. Without either, there is
/// none.
///
/// The tail (how long it sounds after the input stops) comes from the same two. A waveshaper with
/// neither rests at the first silent block.
#[derive(Debug, AudioEffectNode)]
pub struct Waveshaper<F> {
    map: ChannelMap,
    shape: Waveshape,
    oversampling: Option<OversamplingFactor>,
    controls: WaveshaperControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Waveshaper<F> {
    /// Creates a waveshaper with the curve of `shape`, and the knob that sets its drive.
    ///
    /// The drive starts at 1. With `oversampling` of `None` the curve runs at the graph's rate. See
    /// [`Waveshaper`] for an example.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        shape: Waveshape,
        oversampling: Option<OversamplingFactor>,
    ) -> (Self, WaveshaperControls) {
        let controls = WaveshaperControls {
            drive: Param::new(Drive::UNITY),
        };
        let node = Self {
            map,
            shape,
            oversampling,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The sound of a [`Waveshaper`]: the drive of every frame at the rate the shaper runs at.
#[doc(hidden)]
#[derive(Debug)]
pub struct WaveshaperEffect<F> {
    drive: Drive,
    drives: Vec<F>,
}

/// The shaper and the oversampling around it.
#[doc(hidden)]
#[derive(Debug)]
pub struct OversampledShaper<F: Float> {
    shaper: Shaper<F>,
    stage: Stage<F>,
    latency: Latency,
}

impl<F: Float> StatefulProcessor for OversampledShaper<F> {
    fn latency(&self) -> Latency {
        self.latency
    }

    fn tail(&self, floor: Db) -> Tail {
        self.stage.graph_rate_tail(self.shaper.tail(floor))
    }

    fn is_ramping(&self) -> bool {
        self.shaper.is_ramping()
    }

    fn jump_to_target(&mut self) {
        self.shaper.jump_to_target();
    }

    fn is_at_rest(&self) -> bool {
        // The oversampler cannot say whether its filters are empty: its tail has to pass.
        self.stage.factor().is_none() && self.shaper.is_at_rest()
    }

    fn advance(&mut self, frames: Samples) {
        self.shaper.advance(self.stage.runner_frames(frames));
    }

    fn reset(&mut self) {
        self.shaper.reset();
        self.stage.reset();
    }
}

impl<F: Float> AudioEffect<F> for WaveshaperEffect<F> {
    type Controls = WaveshaperControls;
    type State = OversampledShaper<F>;

    fn set_controls(&mut self, _: &mut OversampledShaper<F>, values: &WaveshaperControlsValues) {
        self.drive = values.drive;
    }

    fn process(
        &mut self,
        state: &mut OversampledShaper<F>,
        part: BlockPart<'_, '_, '_, F, WaveshaperControls>,
    ) {
        let modulation = part.modulation().drive;
        let Self { drive, drives } = self;
        part.run(|block, _| {
            let frames = block.frames().get();
            let times = state.stage.times();
            let high = &mut drives[..frames * times];
            if modulation.is_zero(Samples::new(frames)) {
                // The value alone: one reading is every frame's drive.
                high.fill(F::from_design(drive.get()));
            } else {
                for (frame, slot) in high.chunks_exact_mut(times).enumerate() {
                    let value = modulation.apply(drive.get(), frame);
                    let value = value.clamp(Aim::MIN_DRIVE.get(), Aim::MAX_DRIVE.get());
                    slot.fill(F::from_design(value));
                }
            }
            let (input, mut output) = block.split();
            let OversampledShaper { shaper, stage, .. } = state;
            stage.run(&input, &mut output, 0..frames, |block| {
                shaper.process(Some(high), block)
            });
            Ok(())
        });
    }
}

impl<F: Float> AudioEffectNode<F> for Waveshaper<F> {
    type Effect = WaveshaperEffect<F>;

    fn controls(&self) -> WaveshaperControls {
        self.controls.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn new_effect(
        &self,
        config: &RenderConfig,
        _: ChannelMap,
    ) -> Result<(WaveshaperEffect<F>, OversampledShaper<F>), PrepareError> {
        let stage = Stage::new(
            self.oversampling,
            config.sample_rate(),
            self.map.channels(),
            config.max_block(),
        )?;
        let shaper = Shaper::new(self.map.channels(), self.shape, Samples::new(1));
        let adaa = self.shape.antialiasing().latency(stage.factor());
        let latency = stage.latency_with(adaa);
        let effect = WaveshaperEffect {
            drive: self.controls.drive.load(),
            drives: vec![F::ZERO; max_frames(config.max_block(), stage.times())],
        };
        Ok((
            effect,
            OversampledShaper {
                shaper,
                stage,
                latency,
            },
        ))
    }
}

fn max_frames(max_block: MaxBlock, times: usize) -> usize {
    max_block.get().saturating_mul(times)
}
