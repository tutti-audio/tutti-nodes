//! The stereo width node.

use crate::steer::{GRID, Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::StereoWidening;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Samples, StereoWidth};

/// The knob of a [`Width`]. Clones are the same knob.
#[derive(Clone, Debug, Controls)]
pub struct WidthControls {
    /// The width of the image: 0 is mono, 1 leaves the pair as it is, up to 12. A control input
    /// adds to it.
    pub width: Param<StereoWidth>,
}

/// Makes a stereo pair sound narrower or wider.
///
/// It keeps the *mid*, what both sides share, and scales the *side*, how they differ:
/// `L' = M + w S` and `R' = M - w S`, with `M = (L + R) / 2`, `S = (L - R) / 2` and `w` the width.
/// So widening does not make the middle louder. A width of 1 gives back the pair, to within
/// rounding.
///
/// # Examples
///
/// A width of 0 gives both sides the same signal, the mid:
///
/// ```
/// use tutti_nodes_spatial::Width;
/// use tutti_units::StereoWidth;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut width, _knobs) = Width::<f32>::new(StereoWidth::MONO);
///
/// let mut rig = NodeRig::prepare(&mut width, RenderConfig::default())?;
/// let [pair_in, _control] = rig.declaration().audio_inputs().indices()?;
/// let [pair_out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(pair_in).plane_mut(0).fill(0.5);
/// rig.audio_input_mut(pair_in).plane_mut(1).fill(0.25);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(pair_out);
/// assert_eq!(heard.plane(0)[63], 0.375);
/// assert_eq!(heard.plane(1)[63], 0.375);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the pair, stereo |
/// | audio input 1 | the width control input, mono |
/// | audio output 0 | the pair at the new width, stereo |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once its inputs are silent. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Width<F> {
    width: Param<StereoWidth>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Width<F> {
    /// Creates a width node at `width`, and its knob.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_spatial::Width;
    /// use tutti_units::StereoWidth;
    ///
    /// let (_node, knobs) = Width::<f32>::new(StereoWidth::MONO);
    /// knobs.width.store(StereoWidth::new(1.5).unwrap()); // wider than recorded
    /// assert_eq!(knobs.width.load(), StereoWidth::new(1.5).unwrap());
    /// ```
    #[must_use]
    pub fn new(width: StereoWidth) -> (Self, WidthControls) {
        let controls = WidthControls {
            width: Param::new(width),
        };
        let node = Self {
            width: controls.width.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Width<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let width = Control::declare(
            &mut ports,
            self.width.clone(),
            Offset::Linear,
            StereoWidth::MIN..=StereoWidth::MAX,
        );
        let out = ports.audio_output(ChannelMap::STEREO);
        let mut widening = StereoWidening::<F>::new(Samples::new(GRID));
        widening.retarget(StereoWidth::clamped(width.value()));
        widening.jump_to_target();
        let steer = WidthSteer { widening, width };
        Ok(ports.finish(Steered::new::<F>(steer, Latency::ZERO, signal, out)))
    }
}

struct WidthSteer<F> {
    widening: StereoWidening<F>,
    width: Control<StereoWidth>,
}

impl<F: Float> Steer<F, 1> for WidthSteer<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.width.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.width.value_at(inputs, frame)]
    }

    fn values(&self) -> [f64; 1] {
        [self.width.value()]
    }

    fn aim(&mut self, values: [f64; 1]) {
        self.widening.retarget(StereoWidth::clamped(values[0]));
    }

    fn jump(&mut self) {
        self.widening.jump_to_target();
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.widening.process(block)
    }

    fn advance(&mut self, frames: Samples) {
        self.widening.advance(frames);
    }
}
