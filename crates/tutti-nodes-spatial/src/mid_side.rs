//! The mid/side node.

use crate::through::{Apply, Through};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::MidSide as Dsp;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// Which way a [`MidSide`] converts.
///
/// `Encode` turns left and right into mid and side, `(L + R) / 2` and `(L - R) / 2`. `Decode` turns
/// them back, `M + S` and `M - S`.
pub use tutti_dsp_spatial::MidSide as Conversion;

/// Turns a stereo pair into mid and side, or back.
///
/// The *mid* is what the two sides share and the *side* is how they differ. Processing them apart,
/// then decoding, lets you treat the middle of a mix and its edges differently.
///
/// # Examples
///
/// Encoding a pair, with the mid on the first channel:
///
/// ```
/// use tutti_nodes_spatial::{Conversion, MidSide};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let mut encoder = MidSide::<f32>::new(Conversion::Encode);
///
/// let mut rig = NodeRig::prepare(&mut encoder, RenderConfig::default())?;
/// let [pair_in] = rig.declaration().audio_inputs().indices()?;
/// let [pair_out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(pair_in).plane_mut(0).fill(0.5); // left
/// rig.audio_input_mut(pair_in).plane_mut(1).fill(0.25); // right
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(pair_out);
/// assert_eq!(heard.plane(0)[0], 0.375); // mid
/// assert_eq!(heard.plane(1)[0], 0.125); // side
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | left and right to encode, or mid and side to decode |
/// | audio output 0 | the converted pair, stereo |
///
/// # Rounding
///
/// The halving is exact. So where the sum and difference of a pair are exact, decoding gives back
/// the same bits, and otherwise the result is within one rounding of the larger of the two.
///
/// # Latency, tail and idle
///
/// The node has no latency, no tail and no control. It rests once the pair is silent.
#[derive(Debug)]
pub struct MidSide<F> {
    conversion: Conversion,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> MidSide<F> {
    /// Creates a converter in the direction of `conversion`.
    ///
    /// See [`MidSide`] for an example.
    #[must_use]
    pub fn new(conversion: Conversion) -> Self {
        Self {
            conversion,
            float: PhantomData,
        }
    }
}

impl<F: Float> Apply<F> for Dsp {
    fn apply(&self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }
}

impl<F: Float> Node<F> for MidSide<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let out = ports.audio_output(ChannelMap::STEREO);
        Ok((ports, Box::new(Through::new(self.conversion, signal, out))))
    }
}
