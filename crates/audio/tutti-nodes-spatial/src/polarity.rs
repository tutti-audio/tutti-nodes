//! The polarity node.

use crate::through::{Apply, Through};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelIndex, ChannelMap, Float};
use tutti_dsp_spatial::Polarity as Dsp;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

pub use tutti_dsp_spatial::ChannelOutOfRange;

/// The sign of chosen channels flipped.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio output 0: the signal with the chosen channels inverted, of the signal's map.
///
/// The node has no control: the channels it inverts are chosen when it is built, because a flip
/// at a frame would click and a polarity switch belongs to the graph's wiring.
///
/// # Figures
///
/// An inverted channel is its input times -1 exactly (a zero stays a zero of the other sign and a
/// NaN stays a NaN); the other channels are copied bit for bit.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the signal silent the node reports idle.
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelIndex, ChannelMap};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::Polarity;
///
/// let mut flip_right = Polarity::<f32>::new(ChannelMap::STEREO, [ChannelIndex::new(1).unwrap()])?;
/// let (declaration, _processor) = prepare_alone(&mut flip_right, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Polarity<F> {
    map: ChannelMap,
    inverted: Dsp,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Polarity<F> {
    /// A node over `map` that inverts `channels`.
    ///
    /// # Errors
    ///
    /// [`ChannelOutOfRange`] for the first channel named that `map` lacks.
    pub fn new(
        map: ChannelMap,
        channels: impl IntoIterator<Item = ChannelIndex>,
    ) -> Result<Self, ChannelOutOfRange> {
        Ok(Self {
            map,
            inverted: Dsp::new(map.channels(), channels)?,
            float: PhantomData,
        })
    }

    /// A node over `map` that inverts every channel.
    #[must_use]
    pub fn all(map: ChannelMap) -> Self {
        Self {
            map,
            inverted: Dsp::all(map.channels()),
            float: PhantomData,
        }
    }
}

impl<F: Float> Apply<F> for Dsp {
    fn apply(&self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }
}

impl<F: Float> Node<F> for Polarity<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let out = ports.audio_output(self.map);
        Ok((ports, Box::new(Through::new(self.inverted, signal, out))))
    }
}
