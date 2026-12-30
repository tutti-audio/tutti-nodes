//! The panner node.

use crate::fan::Fan;
use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Pan, Samples};

/// The knob of a [`Panner`]. Clones are the same knob.
#[derive(Clone, Debug, Controls)]
pub struct PannerControls {
    /// The position, from -1 (hard left) through 0 to 1 (hard right). A control input adds to it.
    ///
    /// A value outside that range is limited when the node reads it.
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
/// The node has no latency and no tail. It rests once its inputs are silent. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Panner<F> {
    law: PanLaw,
    pan: Param<Pan>,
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
            pan: controls.pan.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Panner<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let pan = Control::declare(
            &mut ports,
            self.pan.clone(),
            Offset::Linear,
            Pan::LEFT..=Pan::RIGHT,
        );
        let out = ports.audio_output(ChannelMap::STEREO);
        let gains = gains(self.law, pan.value());
        let steer = PanSteer {
            law: self.law,
            fan: Fan::new(&gains),
            pan,
        };
        Ok(ports.finish(Steered::new::<F>(steer, Latency::ZERO, signal, out)))
    }
}

/// The left and right gains of the position `value` under `law`.
fn gains(law: PanLaw, value: f64) -> [f64; 2] {
    let (left, right) = pan_gains::<f64>(Pan::clamped(value), law);
    [left, right]
}

struct PanSteer {
    law: PanLaw,
    fan: Fan,
    pan: Control<Pan>,
}

impl<F: Float> Steer<F, 1> for PanSteer {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.pan.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.pan.value_at(inputs, frame)]
    }

    fn values(&self) -> [f64; 1] {
        [self.pan.value()]
    }

    fn aim(&mut self, values: [f64; 1]) {
        self.fan.aim(&gains(self.law, values[0]));
    }

    fn jump(&mut self) {
        self.fan.jump();
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.fan.process(block)
    }

    fn advance(&mut self, frames: Samples) {
        self.fan.advance(frames);
    }
}
