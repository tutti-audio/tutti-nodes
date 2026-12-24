//! The cross-synthesis (vocoder) node and its controls.

use crate::geometry::cola;
use crate::stream::{Engine, Streamed, ring};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{self as dsp, CrossSynthesisError, Lifter};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Ports, Setting};
use tutti_param::{Param, Stepped};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Losses, SampleRate};

/// The [`Lifter`] of a [`CrossSynthesizer`], as a stepped value of a cell: the step is the cutoff
/// less one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EnvelopeLifter(pub Lifter);

impl Stepped for EnvelopeLifter {
    const COUNT: u32 = 1 << 20;

    fn to_step(self) -> u32 {
        u32::try_from(self.0.get() - 1).map_or(Self::COUNT - 1, |step| step.min(Self::COUNT - 1))
    }

    fn from_step(index: u32) -> Self {
        let cutoff = index.min(Self::COUNT - 1) as usize + 1;
        Self(Lifter::new(cutoff).expect("a cutoff of at least 1"))
    }
}

/// The cells an app writes to move a [`CrossSynthesizer`], and what the node refused of them;
/// clones share both.
#[derive(Clone, Debug)]
pub struct CrossSynthesizerControls {
    /// The envelope's cepstral cutoff. It has to be under half the window: a cutoff that is not is
    /// refused, the node keeps the one it has, and [`refused`](Self::refused) counts it.
    pub lifter: Param<EnvelopeLifter>,
    /// The cutoffs refused ([`Losses::refused`]), since the node was built.
    pub refused: Counter<Losses>,
}

/// Why a [`CrossSynthesizer`] was not built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CrossSynthesizerError {
    /// The window and hop give no transform.
    #[error(transparent)]
    Geometry(#[from] StftError),
    /// The window is odd, or the lifter does not fit it.
    #[error(transparent)]
    Envelope(#[from] CrossSynthesisError),
}

/// Why a [`CrossSynthesizer`] cannot be prepared again.
#[derive(Debug, thiserror::Error)]
#[error("the node's count of refused cutoffs is already a processor's")]
struct AlreadyPrepared;

/// A spectral cross-synthesizer, or vocoder, over `tutti_dsp_spectral_mask::CrossSynthesizer`: the
/// spectral envelope of the carrier replaced, frame by frame, by the modulator's.
///
/// Each channel of the carrier takes the envelope of the same channel of the modulator. The
/// envelope is smoothed by the [`Lifter`], its cepstral cutoff, a
/// [control](CrossSynthesizerControls) read at every frame that is a multiple of 16 counted from
/// frame 0 of the graph's outputs, which applies from the next analysis frame. The level follows
/// the modulator: a silent modulator gives silence.
///
/// # Ports
///
/// 1. audio input 0: the carrier, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the modulator, the key, of the carrier's map;
/// 3. audio output 0: the carrier under the modulator's envelope, of the same map.
///
/// # Latency, tail and idle
///
/// The latency is the window. After the last frame at which either input is nonzero the output ends
/// within the latency and the transform's tail (a window less one frame). The node then writes
/// zeros and reports idle. The next nonzero input starts the stream again from silence at its
/// frame. A sample of an input that is not finite reads as 0.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_spectral::{
///     CrossSynthesizer, EnvelopeLifter, HopSize, Lifter, WindowLength,
/// };
/// use tutti_units::Samples;
///
/// let (mut vocoder, controls) = CrossSynthesizer::<f32>::new(
///     ChannelMap::MONO,
///     WindowLength::new(Samples::new(1_024)).unwrap(),
///     HopSize::new(Samples::new(256)).unwrap(),
///     Lifter::new(30).unwrap(),
/// )?;
/// controls.lifter.store(EnvelopeLifter(Lifter::new(60).unwrap()));
/// let (declaration, _processor) = vocoder.prepare(&RenderConfig::default()).unwrap();
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_nodes_spectral::CrossSynthesizerError>(())
/// ```
#[derive(Debug)]
pub struct CrossSynthesizer<F> {
    map: ChannelMap,
    window: WindowLength,
    hop: HopSize,
    lifter: Lifter,
    cells: CrossSynthesizerControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> CrossSynthesizer<F> {
    /// A cross-synthesizer of `map` with a Hann window of `window` frames advanced by `hop` and the
    /// envelope cutoff `lifter`, and the cells that move it.
    ///
    /// # Errors
    ///
    /// [`CrossSynthesizerError::Geometry`] when the squared window does not overlap-add to a
    /// constant at that hop, and [`CrossSynthesizerError::Envelope`] for an odd window or a lifter
    /// that is not under half of it.
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        lifter: Lifter,
    ) -> Result<(Self, CrossSynthesizerControls), CrossSynthesizerError> {
        dsp::CrossSynthesizer::<F>::new(cola(SampleRate::HZ_48000, window, hop)?, lifter)?;
        let (_, refused) = counter::<Losses>();
        let controls = CrossSynthesizerControls {
            lifter: Param::new(EnvelopeLifter(lifter)),
            refused,
        };
        let node = Self {
            map,
            window,
            hop,
            lifter,
            cells: controls.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

/// A dsp synthesizer for each channel, whose carrier and modulator planes are not beside each
/// other in the node's.
struct CrossEngine<F: Float + FftFloat> {
    channels: Vec<dsp::CrossSynthesizer<F>>,
    /// The carrier and the modulator of one channel, a plane of the run each.
    pair: Vec<F>,
    /// The synthesizer's two output planes.
    out: Vec<F>,
    lifter: Setting<EnvelopeLifter>,
    /// The cutoff last given to the synthesizers, taken or refused.
    designed: Lifter,
    refused: CounterWriter<Losses>,
}

impl<F: Float + FftFloat> Engine<F> for CrossEngine<F> {
    fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
        }
    }

    fn aim(&mut self, _at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let lifter = self.lifter.value().0;
        if lifter == self.designed {
            return;
        }
        self.designed = lifter;
        let mut refused = false;
        for channel in &mut self.channels {
            refused |= channel.set_lifter(lifter).is_err();
        }
        if refused {
            self.refused.add(Losses::refused(1));
        }
    }

    fn process(&mut self, input: Planes<'_, F>, mut output: PlanesMut<'_, F>) {
        let frames = input.frames().get();
        let width = self.channels.len();
        for (c, synth) in self.channels.iter_mut().enumerate() {
            let pair = &mut self.pair[..2 * frames];
            pair[..frames].copy_from_slice(input.plane(c));
            pair[frames..].copy_from_slice(input.plane(width + c));
            let to = output.plane_mut(c);
            let (Ok(pair), Ok(out)) = (
                Planes::new(pair, ChannelCount::STEREO),
                PlanesMut::new(&mut self.out[..2 * frames], ChannelCount::STEREO),
            ) else {
                to.fill(F::ZERO);
                continue;
            };
            if synth.process(pair, out).is_ok() {
                to.copy_from_slice(&self.out[..frames]);
            } else {
                to.fill(F::ZERO);
            }
        }
    }
}

impl<F: Float + FftFloat> Node<F> for CrossSynthesizer<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let Some(refused) = self.cells.refused.reopen() else {
            return Err(PrepareError::failed(AlreadyPrepared));
        };
        let mut ports = Ports::new();
        let carrier = ports.audio_input(self.map);
        let modulator = ports.audio_input(self.map);
        let lifter = ports.setting(self.cells.lifter.clone());
        let out = ports.audio_output(self.map);
        let width = self.map.channels().count();
        let block = config.max_block().get();
        let channels = (0..width)
            .map(|_| dsp::CrossSynthesizer::new(geometry, self.lifter))
            .collect::<Result<Vec<_>, _>>()
            .map_err(PrepareError::failed)?;
        // Every channel has the same latency and tail, and a map has at least one.
        let Some(first) = channels.first() else {
            return Err(PrepareError::failed("no channels"));
        };
        let (latency, tail) = (first.latency(), first.tail());
        ports.set_latency(latency);
        let engine = CrossEngine {
            channels,
            pair: vec![F::ZERO; 2 * block],
            out: vec![F::ZERO; 2 * block],
            lifter,
            designed: self.lifter,
            refused,
        };
        let processor = Streamed::new(
            engine,
            vec![(carrier, width), (modulator, width)],
            vec![(out, width)],
            ring(latency, tail),
            block,
        )
        .ok_or_else(|| PrepareError::failed("too many channels"))?;
        Ok(ports.finish(processor))
    }
}
