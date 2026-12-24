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

/// A signal of one channel map converted to another's: the downmix of a surround layout to fewer
/// speakers, the upmix to more, and the conversion of one ambisonic format to another.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the source map given to [`new`](Self::new);
/// 2. audio output 0: the folded signal, of the destination map.
///
/// The input and the output differ in width where the maps do, so the node declares both maps and
/// the graph refuses a wire to a port of another map. The graph never converts a width on its
/// own: a fold is the node an app places where the maps differ. The node has no control.
///
/// # Figures
///
/// The coefficients are those of `tutti_dsp_spatial::Fold`. A speaker the destination lacks folds
/// into the nearest ones at -3 dB (`1/sqrt(2)`, 0.7071) unless [`with_levels`](Self::with_levels)
/// says otherwise, which is the downmix of ITU-R BS.775-2 (Annex 4, Table 2) for a stereo
/// destination: `L' = L + 0.7071 C + 0.7071 LS` and `R' = R + 0.7071 C + 0.7071 RS` for a 5.1
/// signal, the low-frequency channel dropped. A speaker both maps have goes across at gain 1, a
/// lone centre feeds the front pair, an upmix writes silence to a speaker nothing feeds, a
/// destination of one channel is a mono mix (front left and right alone are averaged, anything else
/// is the stereo fold at -3 dB), and one ambisonic format is converted to another by harmonic (N3D
/// is SN3D times `sqrt(2n + 1)` in degree `n`). A map of numbered channels only relabels at equal
/// width. The matrix is not normalised: full scale on every channel of a 5.1 signal is 2.414 on
/// each side of the stereo fold.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the signal silent the node reports idle.
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelMap, SoundSystem};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::Fold;
///
/// let mut fold = Fold::<f32>::new(&ChannelMap::from(SoundSystem::Surround51), &ChannelMap::STEREO)?;
/// let (declaration, _processor) = prepare_alone(&mut fold, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Fold<F: Float> {
    inputs: ChannelMap,
    outputs: ChannelMap,
    fold: Dsp<F>,
}

impl<F: Float> Fold<F> {
    /// A fold from `inputs` into `outputs` at the levels of ITU-R BS.775.
    ///
    /// # Errors
    ///
    /// [`FoldError`] when a channel cannot be placed, never a silent drop.
    pub fn new(inputs: &ChannelMap, outputs: &ChannelMap) -> Result<Self, FoldError> {
        Self::with_levels(inputs, outputs, FoldLevels::default())
    }

    /// A fold from `inputs` into `outputs` at the downmix levels `levels`.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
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
