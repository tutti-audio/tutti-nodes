//! The waveshaper node.

use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_nonlinear::{Waveshape, Waveshaper as Shaper, WaveshaperControls as Aim};
use tutti_graph_controls::{Control, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Drive, Samples};

/// The knob of a [`Waveshaper`].
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct WaveshaperControls {
    /// The gain into the curve: 1 is no extra gain. For a staircase curve it is the steps per unit.
    ///
    /// A control input moves it in octaves: +1 doubles it. The node keeps it from 0 to a very large
    /// limit (the drive `WaveshaperControls::MAX_DRIVE` of `tutti-dsp-nonlinear`).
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
/// The drive is read at every sample, so an input can move it at audio speed. A stored value is
/// heard from the start of the next block, with no glide.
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
#[derive(Debug)]
pub struct Waveshaper<F> {
    map: ChannelMap,
    shape: Waveshape,
    oversampling: Option<OversamplingFactor>,
    drive: Param<Drive>,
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
            drive: controls.drive.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Waveshaper<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let drive = Control::declare(
            &mut ports,
            self.drive.clone(),
            OctaveLaw,
            Aim::MIN_DRIVE..=Aim::MAX_DRIVE,
        );
        let out = ports.audio_output(self.map);
        let stage = Stage::new(
            self.oversampling,
            config.sample_rate(),
            self.map.channels(),
            config.max_block(),
        )?;
        let shaper = Shaper::new(self.map.channels(), self.shape, Samples::new(1));
        let antialiasing = self.shape.antialiasing();
        let adaa = antialiasing.latency(stage.factor());
        let latency = stage.latency_with(adaa);
        ports.set_latency(latency);
        let tail = stage.graph_rate_tail(shaper.tail(Idle::FLOOR));
        let drives = vec![F::ZERO; max_frames(config.max_block(), stage.times())];
        let processor = WaveshaperProcessor {
            shaper,
            stage,
            drives,
            idle: Idle::new(latency, tail),
            signal,
            drive,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// The frames of the runner's rate in the longest block.
fn max_frames(max_block: MaxBlock, times: usize) -> usize {
    max_block.get().saturating_mul(times)
}

struct WaveshaperProcessor<F: Float> {
    shaper: Shaper<F>,
    stage: Stage<F>,
    /// The drive at each frame of the runner's rate.
    drives: Vec<F>,
    idle: Idle,
    signal: AudioInput,
    drive: Control<Drive>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for WaveshaperProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.drive.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            let times = self.stage.times();
            let high = frames.get() * times;
            let drives = &mut self.drives[..high];
            if self.drive.is_silent(&inputs) {
                // The cell alone: one reading is every frame's drive.
                drives.fill(F::from_design(self.drive.value()));
            } else {
                for (frame, slot) in drives.chunks_exact_mut(times).enumerate() {
                    slot.fill(F::from_design(self.drive.value_at(&inputs, frame)));
                }
            }
            let (shaper, drives) = (&mut self.shaper, &self.drives[..high]);
            self.stage
                .run(&input, &mut output, 0..frames.get(), |block| {
                    shaper.process(Some(drives), block)
                });
        }
        if self.idle.rest(quiet, frames, || {
            // A reset would end a glide.
            if !StatefulProcessor::is_ramping(&self.shaper) {
                self.shaper.reset();
            }
            self.stage.reset();
        }) {
            io.report_idle();
        }
    }
}
