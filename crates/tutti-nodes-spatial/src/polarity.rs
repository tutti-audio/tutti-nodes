//! The polarity node.

use crate::through::{Apply, Through};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelIndex, ChannelMap, Float};
use tutti_dsp_spatial::Polarity as Dsp;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

pub use tutti_dsp_spatial::ChannelOutOfRange;

/// Flips the sign of chosen channels, which turns their waves upside down.
///
/// Use it to fix a microphone or a loudspeaker that is wired the other way round. The channels are
/// chosen when the node is built, because a flip while playing would click.
///
/// # Examples
///
/// Flipping the right channel:
///
/// ```
/// use tutti_buffers::{ChannelIndex, ChannelMap};
/// use tutti_nodes_spatial::Polarity;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let right = ChannelIndex::new(1).unwrap();
/// let mut flip = Polarity::<f32>::new(ChannelMap::STEREO, [right])?;
///
/// let mut rig = NodeRig::prepare(&mut flip, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.5);
/// rig.audio_input_mut(signal).plane_mut(1).fill(0.5);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(out);
/// assert_eq!(heard.plane(0)[0], 0.5);
/// assert_eq!(heard.plane(1)[0], -0.5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to the constructor |
/// | audio output 0 | the signal with the chosen channels inverted |
///
/// An inverted channel is its input times -1 exactly, and the others are copied unchanged.
///
/// # Latency, tail and idle
///
/// The node has no latency, no tail and no control. It rests once the signal is silent.
#[derive(Debug)]
pub struct Polarity<F> {
    map: ChannelMap,
    inverted: Dsp,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Polarity<F> {
    /// Creates a node over `map` that inverts `channels`.
    ///
    /// See [`Polarity`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ChannelOutOfRange`] for the first of `channels` that `map` does not have.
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

    /// Creates a node that inverts every channel of `map`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spatial::Polarity;
    ///
    /// let flip = Polarity::<f32>::all(ChannelMap::STEREO);
    /// # let _ = flip;
    /// ```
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
