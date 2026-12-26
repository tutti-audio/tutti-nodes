//! The fold node.

use crate::through::{Apply, Through};
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::{Fold as Dsp, FoldError, FoldLevels};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};

impl<F: Float> Apply<F> for Dsp<F> {
    fn apply(&self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.process(block)
    }
}

/// Converts one set of channels into another, such as 5.1 surround into stereo.
///
/// A *downmix* plays a mix made for many speakers on fewer, and an *upmix* the other way. It also
/// converts between ambisonic formats. The graph never converts channels on its own.
///
/// # Examples
///
/// The centre of a 5.1 mix goes to both stereo sides, 3 dB quieter:
///
/// ```
/// use tutti_buffers::{ChannelMap, SoundSystem};
/// use tutti_nodes_spatial::Fold;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let surround = ChannelMap::from(SoundSystem::Surround51);
/// let mut fold = Fold::<f32>::new(&surround, &ChannelMap::STEREO)?;
///
/// let mut rig = NodeRig::prepare(&mut fold, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(2).fill(1.0); // left, right, centre, ...
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!((heard.plane(0)[0] - 0.7071).abs() < 1e-4);
/// assert!((heard.plane(1)[0] - 0.7071).abs() < 1e-4);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the source channels |
/// | audio output 0 | the converted signal, with the destination channels |
///
/// # What goes where
///
/// - A speaker both have goes straight across.
/// - A speaker the destination lacks goes to the nearest ones, 3 dB down (times 0.7071).
/// - An upmix leaves silent the speakers that nothing feeds. A lone centre feeds the front pair.
/// - A mono destination takes the average of a left and right pair, or else the stereo fold at -3
///   dB.
/// - One ambisonic format becomes another, channel by channel.
/// - Numbered channels with no places are only relabelled, at equal width.
///
/// For a 5.1 signal into stereo this is the downmix of ITU-R BS.775-2 (Annex 4, Table 2):
/// `L' = L + 0.7071 C + 0.7071 LS` and `R' = R + 0.7071 C + 0.7071 RS`, with the low-frequency
/// channel dropped.
///
/// The result is not scaled down: a 5.1 signal at full scale everywhere gives 2.414 on each side.
/// The coefficients are those of `tutti_dsp_spatial::Fold`.
///
/// # Latency, tail and idle
///
/// The node has no latency, no tail and no control. It rests once the signal is silent.
#[derive(Debug)]
pub struct Fold<F: Float> {
    inputs: ChannelMap,
    outputs: ChannelMap,
    fold: Dsp<F>,
}

impl<F: Float> Fold<F> {
    /// Creates a conversion from `inputs` to `outputs` at the standard levels of ITU-R BS.775.
    ///
    /// See [`Fold`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`FoldError`] if a channel cannot be placed. A channel is never dropped silently.
    pub fn new(inputs: &ChannelMap, outputs: &ChannelMap) -> Result<Self, FoldError> {
        Self::with_levels(inputs, outputs, FoldLevels::default())
    }

    /// Creates a conversion with your own downmix levels.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, SoundSystem};
    /// use tutti_nodes_spatial::{Fold, FoldLevels};
    ///
    /// let surround = ChannelMap::from(SoundSystem::Surround51);
    /// let fold = Fold::<f32>::with_levels(&surround, &ChannelMap::STEREO, FoldLevels::default());
    /// assert!(fold.is_ok());
    /// ```
    pub fn with_levels(
        inputs: &ChannelMap,
        outputs: &ChannelMap,
        levels: FoldLevels,
    ) -> Result<Self, FoldError> {
        Ok(Self {
            inputs: *inputs,
            outputs: *outputs,
            fold: Dsp::with_levels(inputs, outputs, levels)?,
        })
    }
}

impl<F: Float> Node<F> for Fold<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.inputs);
        let out = ports.audio_output(self.outputs);
        Ok((
            ports,
            Box::new(Through::new(self.fold.clone(), signal, out)),
        ))
    }
}
