//! The cross-synthesis (vocoder) node.

use crate::geometry::cola;
use crate::stream::{Engine, Streamed, ring};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{self as dsp, CrossSynthesisError, Lifter};
use tutti_dsp_stft::{FftFloat, HopSize, Stft, StftError, WindowLength};
use tutti_graph_node::{Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_units::SampleRate;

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

/// A spectral cross-synthesizer, or vocoder, over `tutti_dsp_spectral_mask::CrossSynthesizer`: the
/// spectral envelope of the carrier replaced, frame by frame, by the modulator's.
///
/// Each channel of the carrier takes the envelope of the same channel of the modulator. The
/// envelope is smoothed by the [`Lifter`], its cepstral cutoff, fixed when the node is built. The
/// level follows the modulator: a silent modulator gives silence.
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
/// use tutti_nodes_spectral::{CrossSynthesizer, HopSize, Lifter, WindowLength};
/// use tutti_units::Samples;
///
/// let mut vocoder = CrossSynthesizer::<f32>::new(
///     ChannelMap::MONO,
///     WindowLength::new(Samples::new(1_024)).unwrap(),
///     HopSize::new(Samples::new(256)).unwrap(),
///     Lifter::new(30).unwrap(),
/// )?;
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
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> CrossSynthesizer<F> {
    /// A cross-synthesizer of `map` with a Hann window of `window` frames advanced by `hop` and the
    /// envelope cutoff `lifter`.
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
    ) -> Result<Self, CrossSynthesizerError> {
        dsp::CrossSynthesizer::<F>::new(cola(SampleRate::HZ_48000, window, hop)?, lifter)?;
        Ok(Self {
            map,
            window,
            hop,
            lifter,
            float: PhantomData,
        })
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
}

impl<F: Float + FftFloat> Engine<F> for CrossEngine<F> {
    fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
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
        let mut ports = Declaration::new();
        let carrier = ports.audio_input(self.map);
        let modulator = ports.audio_input(self.map);
        let out = ports.audio_output(self.map);
        let width = self.map.channels().count();
        let block = config.max_block().get();
        let channels = (0..width)
            .map(|_| dsp::CrossSynthesizer::new(geometry, self.lifter))
            .collect::<Result<Vec<_>, _>>()
            .map_err(PrepareError::failed)?;
        // The synthesizers' latency and tail are their transform's.
        let transform = Stft::<F>::new(ChannelCount::STEREO, geometry);
        let latency = transform.latency();
        ports.set_latency(latency);
        let engine = CrossEngine {
            channels,
            pair: vec![F::ZERO; 2 * block],
            out: vec![F::ZERO; 2 * block],
        };
        let processor = Streamed::new(
            engine,
            vec![(carrier, width), (modulator, width)],
            vec![(out, width)],
            ring(latency, transform.tail()),
            block,
        )
        .ok_or_else(|| PrepareError::failed("too many channels"))?;
        Ok((ports, Box::new(processor)))
    }
}
