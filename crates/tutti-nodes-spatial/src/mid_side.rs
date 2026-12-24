//! The mid/side node.

use crate::through::{Apply, Through};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::MidSide as Dsp;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

/// Which way a [`MidSide`] converts: the algorithm of `tutti_dsp_spatial::MidSide`.
///
/// `Encode` takes left/right in and writes channel 0 as `(L + R) / 2` and channel 1 as
/// `(L - R) / 2`; `Decode` takes mid/side in and writes `M + S` and `M - S`.
pub use tutti_dsp_spatial::MidSide as Conversion;

/// A stereo pair converted to mid/side, or back.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the pair, stereo (left/right for [`Encode`](Conversion::Encode), mid/side for
///    [`Decode`](Conversion::Decode));
/// 2. audio output 0: the converted pair, stereo.
///
/// The node has no control.
///
/// # Figures
///
/// The mid is the half sum and the side the half difference, `M = (L + R) / 2` and
/// `S = (L - R) / 2`, so `L = M + S` and `R = M - S`. The halving is exact, so a pair whose sum
/// and difference are exact decodes to what was encoded bit for bit, and any other pair to within
/// one rounding of the larger of `|L|` and `|R|` times the width's epsilon.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the signal silent the node reports idle.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::{Conversion, MidSide};
///
/// let mut encoder = MidSide::<f32>::new(Conversion::Encode);
/// let (declaration, _processor) = prepare_alone(&mut encoder, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct MidSide<F> {
    conversion: Conversion,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> MidSide<F> {
    /// A converter of `conversion`.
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
