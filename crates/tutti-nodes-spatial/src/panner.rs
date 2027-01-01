//! The panner node.

use crate::fan::Fan;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, BlockPart, EffectControls};
use tutti_param::{Controls, Param};
use tutti_units::Pan;

/// The knob of a [`Panner`]. Clones are the same knob.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct PannerControls {
    /// The position, from -1 (hard left) through 0 to 1 (hard right). A control input adds to it.
    ///
    /// A value outside that range is limited when the node reads it.
    #[control(Linear, Pan::LEFT..=Pan::RIGHT)]
    pub pan: Param<Pan>,
}

/// Places a mono source between a left and a right speaker.
///
/// A *pan law* says how loud each speaker is as the source moves across. You choose it when the
/// node is built.
///
/// # Examples
///
/// A source moved hard left comes out of the left speaker only:
///
/// ```
/// use tutti_nodes_spatial::{PanLaw, Panner};
/// use tutti_units::Pan;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut panner, _knobs) = Panner::<f32>::new(PanLaw::Sine, Pan::LEFT);
///
/// let mut rig = NodeRig::prepare(&mut panner, RenderConfig::default())?;
/// let [source, _control] = rig.declaration().audio_inputs().indices()?;
/// let [pair] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(source).plane_mut(0).fill(0.5);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(pair);
/// assert!((heard.plane(0)[63] - 0.5).abs() < 1e-6);
/// assert!(heard.plane(1)[63].abs() < 1e-6);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one in a graph, moved while it plays.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the source, mono |
/// | audio input 1 | the position control input, mono |
/// | audio output 0 | the left and right speaker, stereo |
///
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
///
/// # The pan laws
///
/// With `p` the position, the two gains are:
///
/// | Law | left | right |
/// |---|---|---|
/// | `Linear` | `(1 - p) / 2` | `(1 + p) / 2` |
/// | `SquareRoot` | `sqrt((1 - p) / 2)` | `sqrt((1 + p) / 2)` |
/// | `Sine` | `cos(pi (1 + p) / 4)` | `sin(pi (1 + p) / 4)` |
/// | `Compromise` | `sqrt(cos(pi (1 + p) / 4) (1 - p) / 2)` | `sqrt(sin(pi (1 + p) / 4) (1 + p) / 2)` |
///
/// In the middle each side is 6 dB down under `Linear`, and 3 dB down under `SquareRoot` and
/// `Sine`. At the hard ends every law gives `(1, 0)` and `(0, 1)`.
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once its inputs are silent and its gains have
/// arrived: a change of position glides over 16 frames, and the node reports idle after the block
/// in which the glide ends. See [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug, AudioEffectNode)]
pub struct Panner<F> {
    law: PanLaw,
    controls: PannerControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Panner<F> {
    /// Creates a panner with the law `law`, at `pan`, and its knob.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_spatial::{PanLaw, Panner};
    /// use tutti_units::Pan;
    ///
    /// let (_node, knobs) = Panner::<f32>::new(PanLaw::Sine, Pan::default());
    /// knobs.pan.store(Pan::RIGHT);
    /// assert_eq!(knobs.pan.load(), Pan::RIGHT);
    /// ```
    #[must_use]
    pub fn new(law: PanLaw, pan: Pan) -> (Self, PannerControls) {
        let controls = PannerControls {
            pan: Param::new(pan),
        };
        let node = Self {
            law,
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The sound of a [`Panner`].
#[doc(hidden)]
#[derive(Debug)]
pub struct PannerEffect {
    law: PanLaw,
}

fn gains(law: PanLaw, pan: Pan) -> [f64; 2] {
    let (left, right) = pan_gains::<f64>(pan, law);
    [left, right]
}

impl<F: Float> AudioEffect<F> for PannerEffect {
    type Controls = PannerControls;
    type State = Fan;

    fn set_controls(&mut self, fan: &mut Fan, values: &PannerControlsValues) {
        fan.aim(&gains(self.law, values.pan));
    }

    fn process(&mut self, fan: &mut Fan, part: BlockPart<'_, '_, '_, F, PannerControls>) {
        part.run(|block, _| fan.process(block));
    }
}

impl<F: Float> AudioEffectNode<F> for Panner<F> {
    type Effect = PannerEffect;

    fn controls(&self) -> PannerControls {
        self.controls.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        ChannelMap::MONO
    }

    fn output_channels(&self) -> ChannelMap {
        ChannelMap::STEREO
    }

    fn new_effect(
        &self,
        _: &RenderConfig,
        _: ChannelMap,
    ) -> Result<(PannerEffect, Fan), PrepareError> {
        let fan = Fan::new(&gains(self.law, self.controls.pan.load()));
        Ok((PannerEffect { law: self.law }, fan))
    }
}
