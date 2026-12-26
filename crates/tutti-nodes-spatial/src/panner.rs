//! The panner node.

use crate::fan::Fan;
use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Pan, Samples};

/// The cell an app writes to move a [`Panner`]; clones share the cell.
///
/// The position is clamped to `Pan::LEFT` up to `Pan::RIGHT` where the node reads it, after the
/// control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct PannerControls {
    /// The position from -1 (hard left) to 1 (hard right). A control input adds to it.
    pub pan: Param<Pan>,
}

/// A mono source placed between a left and a right speaker by a pan law.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the source, mono;
/// 2. audio input 1: the position control input, mono, an offset added to the position;
/// 3. audio output 0: the left and the right feed, stereo.
///
/// The input and the output differ in width, so the node declares both maps and the graph refuses a
/// wire to a port of another width. A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The two feeds are the source times the gains `tutti_dsp_spatial::pan_gains` gives for the
/// position under the [`PanLaw`] chosen when the node is built. With `p` the position, the laws
/// are:
///
/// | Law | left | right |
/// |---|---|---|
/// | `Linear` | `(1 - p) / 2` | `(1 + p) / 2` |
/// | `SquareRoot` | `sqrt((1 - p) / 2)` | `sqrt((1 + p) / 2)` |
/// | `Sine` | `cos(pi (1 + p) / 4)` | `sin(pi (1 + p) / 4)` |
/// | `Compromise` | `sqrt(cos(pi (1 + p) / 4) (1 - p) / 2)` | `sqrt(sin(pi (1 + p) / 4) (1 + p) / 2)` |
///
/// The centre is 6 dB down on each side under `Linear` and 3 dB down under `SquareRoot` and `Sine`;
/// the hard ends are `(1, 0)` and `(0, 1)` under every law.
///
/// Each gain is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value the position has at that frame, and moves in a straight line to it in
/// [`GRID`](crate::GRID) frames. A block that starts between two points keeps the aim of the block
/// before. A control input that is NaN or infinite at that frame moves nothing.
///
/// With the control inputs silent the cells are read once a block, at its first such frame, so a
/// write made while a block renders is heard from the next one on.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is none: with the source and the control input silent the node
/// reports idle, whether or not the gains have arrived at their aims.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the gains on by the
/// frames skipped before it reads a cell, so the output is that of a node called all along. A node
/// first called past frame 0 of the graph's outputs takes its cell's position at once.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::{PanLaw, Panner};
/// use tutti_units::Pan;
///
/// let (mut panner, controls) = Panner::<f32>::new(PanLaw::Sine, Pan::default());
/// controls.pan.store(Pan::LEFT);
/// let (declaration, _processor) = prepare_alone(&mut panner, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Panner<F> {
    law: PanLaw,
    pan: Param<Pan>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Panner<F> {
    /// A panner under `law`, at `pan`, and the cell that moves the position.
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
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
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
