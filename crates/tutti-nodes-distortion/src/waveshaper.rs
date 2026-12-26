//! The waveshaper node.

use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{Waveshape, Waveshaper as Shaper, WaveshaperControls as Aim};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Drive, Samples};

/// The cell an app writes to move a [`Waveshaper`]; clones share it.
///
/// The drive is kept from the dsp's `WaveshaperControls::MIN_DRIVE` (0) up to its `MAX_DRIVE` (a
/// quarter of the largest `f32`, where a curve's products stop being finite) where the node reads
/// it, after the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct WaveshaperControls {
    /// The gain into the curve, or the levels per unit of a staircase. A control input moves it
    /// in octaves: +1 doubles it.
    pub drive: Param<Drive>,
}

/// A memoryless waveshaper over tutti-dsp-nonlinear, of a curve, an antialiasing order and a
/// width chosen when it is built, optionally run at a multiple of the graph's rate.
///
/// The curve and the order are a `Waveshape`, which holds only pairs that exist. The drive is read
/// at every frame, so a control input at audio rate moves it per frame, and a write to its cell is
/// heard from the next block's first frame. At unity drive `Tanh`, `Atan` and `Softsign` pass a
/// small signal unchanged and bend a large one toward plus and minus 1; every curve passes 0 to 0.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the drive control input, mono, an offset in octaves;
/// 3. audio output 0: the shaped signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Oversampling
///
/// With a factor the curve runs between the up- and down-sampling halves of the half-band
/// oversampler of tutti-dsp-fir (100 dB of stopband, a passband to 0.9 of the Nyquist frequency),
/// so the harmonics the curve makes above the graph's Nyquist frequency are removed by the
/// down-sampling filter instead of folding. Without one (`None`) the curve runs at the graph's
/// rate.
///
/// # Latency, tail and idle
///
/// The latency is the oversampler's round trip (`Oversampler::latency`, none without a factor)
/// plus the delay of the antialiasing order at the oversampled rate (`Antialiasing::latency` with
/// the factor: none for no order, half a frame rounded up to 1 for the first order at the graph's
/// rate). The tail is the same sum of ring-outs (`Antialiasing::tail`, rounded up to the graph's
/// rate, and the oversampler's `tail`): a curve with no order and no factor has `Tail::None` and the
/// node reports idle in the first block whose inputs are all silent, and clears the state of the
/// half-bands and of the antialiasing in that call.
/// A write to the drive wakes a skipped node (`Processor::wakes`), so from that call on it plays as
/// a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_nonlinear::{Curve, Waveshape};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_distortion::Waveshaper;
/// use tutti_units::Drive;
///
/// let (mut shaper, controls) =
///     Waveshaper::<f32>::new(ChannelMap::STEREO, Waveshape::new(Curve::Tanh), None);
/// controls.drive.store(Drive::new(3.0));
/// let (declaration, _processor) = prepare_alone(&mut shaper, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Waveshaper<F> {
    map: ChannelMap,
    shape: Waveshape,
    oversampling: Option<OversamplingFactor>,
    drive: Param<Drive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Waveshaper<F> {
    /// A waveshaper of `shape` over `map`, at unity drive, run at `oversampling` times the
    /// graph's rate (`None`: at the graph's rate), and the cell that moves the drive.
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
            Offset::Octaves,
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
        ports.set_latency(stage.latency_with(adaa));
        let tail = stage.graph_rate_tail(shaper.tail());
        let drives = vec![F::ZERO; max_frames(config.max_block(), stage.times())];
        let processor = WaveshaperProcessor {
            shaper,
            stage,
            drives,
            idle: Idle::new(tail),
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
            self.shaper.reset();
            self.stage.reset();
        }) {
            io.report_idle();
        }
    }
}
