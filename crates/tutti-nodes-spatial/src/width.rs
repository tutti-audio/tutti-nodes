//! The stereo width node.

use crate::steer::{GRID, Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::StereoWidening;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Samples, StereoWidth};

/// The cell an app writes to move a [`Width`]; clones share the cell.
///
/// The width is clamped to `StereoWidth::MONO` (0) up to `StereoWidth::MAX` (12) where the node
/// reads it, after the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct WidthControls {
    /// The width of the image: 0 is the mono sum, 1 the pair as it is. A control input adds to it.
    pub width: Param<StereoWidth>,
}

/// The side of a stereo pair scaled with the mid kept: `L' = M + w S` and `R' = M - w S`, with
/// `M = (L + R) / 2`, `S = (L - R) / 2` and `w` the width.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the pair, stereo;
/// 2. audio input 1: the width control input, mono, an offset added to the width;
/// 3. audio output 0: the pair at the width, stereo.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// A width of 0 writes the mid to both channels, so the two channels are the same bits; a width of
/// 1 is the pair as it is (to within the rounding of `M + S`); a larger width widens the image
/// without making the mid louder.
///
/// The width is aimed at every frame that is a multiple of [`GRID`] (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value the control has at that frame, and the dsp's `StereoWidening` moves in a straight line
/// to it in [`GRID`] frames. A control input that is NaN or infinite at that frame
/// moves nothing.
///
/// With the control inputs silent the cells are read once a block, at its first such frame, so a
/// write made while a block renders is heard from the next one on.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the pair and the control input silent the node reports
/// idle, whether or not the width has arrived at its aim.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the width on by the
/// frames skipped before it reads a cell, so the output is that of a node called all along. A node
/// first called past frame 0 of the graph's outputs takes its cell's width at once.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::Width;
/// use tutti_units::StereoWidth;
///
/// let (mut width, controls) = Width::<f32>::new(StereoWidth::MONO);
/// controls.width.store(StereoWidth::new(1.5).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut width, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Width<F> {
    width: Param<StereoWidth>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Width<F> {
    /// A widening at `width`, and the cell that moves it.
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
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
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
