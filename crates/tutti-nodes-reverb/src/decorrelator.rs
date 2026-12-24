//! The decorrelator node.

use crate::fixed::Fixed;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_reverb::{Decorrelator as Dsp, VelvetDensity, VelvetLength};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// A velvet-noise decorrelator as a node: each channel of the signal through its own sparse filter,
/// so that one signal sent to every channel comes out as that many copies that differ.
///
/// The filter is `tutti-dsp-reverb`'s `Decorrelator` (Alary, Politis and Valimaki, "Velvet-Noise
/// Decorrelator", 2017): a sparse FIR on each channel whose taps are a velvet-noise sequence of
/// `floor(length * density)` pulses of `+1` or `-1`, one in each period of `rate / density` frames at
/// a random place in it, under an envelope that falls 60 dB over the length and scaled so that white
/// noise keeps its power: the energy gain of each channel's filter is exactly 1. Each channel draws
/// its own sequence from the seed, so two channels' filters are two sparse sequences whose inner
/// product at lag 0, the correlation of their outputs to a white input, stays small. The sequences
/// are drawn in `prepare`, from the sample rate: a density above the rate is refused there.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio output 0: the filtered signal, of the signal's map.
///
/// The node has no control: the density, the length and the seed are fixed when it is built.
///
/// # Latency, tail and idle
///
/// The latency is none: the first pulse of a channel's sequence may sit at its first frame, and the
/// place of the pulses is the decorrelation. With the signal silent for the latest pulse of any
/// channel the node reports idle and clears the lines in that call, so that the calls the renderer
/// then skips and calls that would have filtered silence give the same bits. The tail is the dsp's
/// `Decorrelator::tail`, exact because the filter has no feedback.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::{VelvetDensity, VelvetLength};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_reverb::Decorrelator;
///
/// let mut decorrelator = Decorrelator::<f32>::new(
///     ChannelMap::STEREO,
///     VelvetDensity::DEFAULT,
///     VelvetLength::DEFAULT,
///     1,
/// );
/// let (declaration, _processor) = prepare_alone(&mut decorrelator, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Decorrelator<F> {
    map: ChannelMap,
    density: VelvetDensity,
    length: VelvetLength,
    seed: u64,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Decorrelator<F> {
    /// A decorrelator of a signal of `map`, whose channels' sequences have `density` pulses a
    /// second over `length`, drawn from `seed`.
    #[must_use]
    pub fn new(map: ChannelMap, density: VelvetDensity, length: VelvetLength, seed: u64) -> Self {
        Self {
            map,
            density,
            length,
            seed,
            float: PhantomData,
        }
    }
}

impl<F: Float> Node<F> for Decorrelator<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let out = ports.audio_output(self.map);
        let filter = Dsp::new(
            self.map.channels(),
            cx.config().sample_rate(),
            self.density,
            self.length,
            self.seed,
        )
        .map_err(PrepareError::failed)?;
        Ok((ports, Box::new(Fixed::new(filter, signal, out))))
    }
}
