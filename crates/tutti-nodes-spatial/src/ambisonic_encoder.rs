//! The ambisonic encoder node.

use crate::angles::{bearings, direction};
use crate::steer::{GRID, Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{AmbisonicFormat, Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{AmbisonicEncoder as Dsp, Harmonics, HarmonicsError};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Azimuth, Direction, Elevation, Samples};

/// The cells an app writes to move an [`AmbisonicEncoder`]; clones share the cells.
///
/// The bearing is clamped to -360 up to 360 degrees and wrapped to -180 up to 180 where the node
/// reads it, after the control input has moved it, and the height to -90 up to 90 degrees; the
/// cells keep what was written.
#[derive(Clone, Debug, Controls)]
pub struct AmbisonicEncoderControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input
    /// adds degrees to it.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal plane in degrees. A control input adds
    /// degrees to it.
    pub elevation: Param<Elevation>,
}

/// A mono source placed in an ambisonic sound field: channel `c` is the source times the real
/// spherical harmonic `c` of its direction.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the source, mono;
/// 2. audio input 1: the bearing control input, mono, an offset in degrees;
/// 3. audio input 2: the height control input, mono, an offset in degrees;
/// 4. audio output 0: the field, of the ambisonic map of the [`AmbisonicFormat`] given to
///    [`new`](Self::new).
///
/// The input and the output differ in width, so the node declares both maps and the graph refuses
/// a wire to a port of another width. A control input left unwired reads silence, which moves
/// nothing.
///
/// # Convention
///
/// The channels are in the AmbiX convention (Nachbar, Zotter, Deleflie and Sontacchi, "AmbiX - A
/// Suggested Ambisonics Format", 2011): ACN order, `acn = n^2 + n + m` for the degree `n` and
/// index `m` in `-n..=n`, with the real spherical harmonics without the Condon-Shortley phase,
/// scaled SN3D, or N3D (SN3D times `sqrt(2n + 1)` in degree `n`). The first four channels are
/// `1, y, z, x` with `x` ahead, `y` to the left and `z` up: a source at bearing `phi`
/// (counter-clockwise from the front) and height `theta` has `y = sin(phi) cos(theta)`,
/// `z = sin(theta)` and `x = cos(phi) cos(theta)`. A format of another order or scaling is
/// refused by [`new`](Self::new).
///
/// # Controls
///
/// The coefficients are aimed at every frame that is a multiple of [`GRID`] (counted
/// from frame 0 of the graph's outputs, so the output does not depend on where the blocks were
/// cut), at the direction the controls have at that frame, and each moves in a straight line to
/// its new value in [`GRID`] frames. A control input that is NaN or infinite at that
/// frame moves nothing.
///
/// With the control inputs silent the cells are read once a block, at its first such frame, so a
/// write made while a block renders is heard from the next one on.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the source and both control inputs silent the node
/// reports idle, whether or not a glide has arrived. A write to a cell wakes a skipped node. The
/// first call after a skip moves the coefficients on by the frames skipped
/// (`AmbisonicEncoder::advance` of the dsp) before it reads a cell, so from that call on the node
/// plays as one called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::{AmbisonicFormat, AmbisonicOrder};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::AmbisonicEncoder;
/// use tutti_units::{Azimuth, Direction, Elevation};
///
/// let format = AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap());
/// let left = Direction::new(Azimuth::new(90.0), Elevation::default());
/// let (mut encoder, controls) = AmbisonicEncoder::<f32>::new(format, left)?;
/// controls.azimuth.store(Azimuth::new(0.0));
/// let (declaration, _processor) = prepare_alone(&mut encoder, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct AmbisonicEncoder<F> {
    format: AmbisonicFormat,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AmbisonicEncoder<F> {
    /// An encoder to `format` with the source at `direction`, and the cells that move it.
    ///
    /// # Errors
    ///
    /// [`HarmonicsError`] for a format other than ACN order with SN3D or N3D scaling and for a
    /// direction whose bearing is NaN or infinite.
    pub fn new(
        format: AmbisonicFormat,
        direction: Direction,
    ) -> Result<(Self, AmbisonicEncoderControls), HarmonicsError> {
        Harmonics::new(format, direction)?;
        let controls = AmbisonicEncoderControls {
            azimuth: Param::new(direction.azimuth),
            elevation: Param::new(direction.elevation),
        };
        let node = Self {
            format,
            azimuth: controls.azimuth.clone(),
            elevation: controls.elevation.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

impl<F: Float> Node<F> for AmbisonicEncoder<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let azimuth =
            Control::declare(&mut ports, self.azimuth.clone(), Offset::Linear, bearings());
        let elevation = Control::declare(
            &mut ports,
            self.elevation.clone(),
            Offset::Linear,
            Elevation::DOWN..=Elevation::UP,
        );
        let out = ports.audio_output(ChannelMap::Ambisonic(self.format));
        let dsp = Dsp::new(
            self.format,
            direction(azimuth.value(), elevation.value()),
            Samples::new(GRID),
        )
        .map_err(|error| PrepareError::Failed(Box::new(error)))?;
        let steer = EncoderSteer {
            dsp,
            azimuth,
            elevation,
        };
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
    }
}

struct EncoderSteer {
    dsp: Dsp,
    azimuth: Control<Azimuth>,
    elevation: Control<Elevation>,
}

impl<F: Float> Steer<F, 2> for EncoderSteer {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.azimuth.is_silent(inputs) && self.elevation.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 2] {
        [
            self.azimuth.value_at(inputs, frame),
            self.elevation.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 2] {
        [self.azimuth.value(), self.elevation.value()]
    }

    fn aim(&mut self, values: [f64; 2]) {
        self.dsp.retarget(direction(values[0], values[1]));
    }

    fn jump(&mut self) {
        self.dsp.jump_to_target();
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.dsp.process(block)
    }

    fn advance(&mut self, frames: Samples) {
        self.dsp.advance(frames);
    }
}
