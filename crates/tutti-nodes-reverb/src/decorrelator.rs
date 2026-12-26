//! The decorrelator node.

use crate::fixed::Fixed;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_reverb::{Decorrelator as Dsp, VelvetDensity, VelvetLength};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// Spreads one sound across several channels so that the copies differ, with no audible echo.
///
/// Send a mono source to both inputs and the two outputs sound wide instead of centred. Each
/// channel goes through its own short filter of scattered clicks, known as *velvet noise*.
///
/// Each filter keeps the loudness of noise exactly. The node has no control.
///
/// # Examples
///
/// One click on each of two channels. The energy that comes out of each is that of the click:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::{VelvetDensity, VelvetLength};
/// use tutti_nodes_reverb::Decorrelator;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let mut spread = Decorrelator::<f32>::new(
///     ChannelMap::STEREO,
///     VelvetDensity::DEFAULT,
///     VelvetLength::DEFAULT,
///     1, // the seed: the same seed gives the same filters
/// );
///
/// let mut rig = NodeRig::prepare(&mut spread, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut energy = [0.0f32; 2];
/// let mut differ = false;
/// for block in 0..16 {
///     let mut input = rig.audio_input_mut(signal);
///     for channel in 0..2 {
///         input.plane_mut(channel).fill(0.0);
///         if block == 0 {
///             input.plane_mut(channel)[0] = 1.0;
///         }
///     }
///     # let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     let output = rig.audio_output(out);
///     for channel in 0..2 {
///         energy[channel] += output.plane(channel).iter().map(|y| y * y).sum::<f32>();
///     }
///     differ |= output.plane(0) != output.plane(1);
/// }
/// assert!((energy[0] - 1.0).abs() < 1e-4 && (energy[1] - 1.0).abs() < 1e-4);
/// assert!(differ);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio output 0 | the filtered signal, with the same channels |
///
/// # The filters
///
/// Each is a filter of `floor(length * density)` pulses of +1 or -1. One pulse falls at a random
/// place in each stretch of `rate / density` frames, under an envelope that falls 60 dB over the
/// length (Alary, Politis and Välimäki, "Velvet-Noise Decorrelator", 2017).
///
/// Every channel draws its own pulses from the seed, so two channels are hardly correlated. They
/// are drawn when the graph prepares the node, and a density above the sample rate is refused
/// there.
///
/// # Latency, tail and idle
///
/// The node has no latency. Its tail is exactly its longest filter, after which it rests.
///
/// A block with a NaN or an infinity is passed on, and the node then forgets what it heard.
#[derive(Debug)]
pub struct Decorrelator<F> {
    map: ChannelMap,
    density: VelvetDensity,
    length: VelvetLength,
    seed: u64,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Decorrelator<F> {
    /// Creates a decorrelator for the channels of `map`.
    ///
    /// Its filters have `density` pulses a second over `length`, drawn from `seed`. See
    /// [`Decorrelator`] for an example.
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
