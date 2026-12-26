//! The ambisonic rotator node.

use crate::angles::{bearings, direction};
use crate::steer::{GRID, Steer, Steered};
use core::marker::PhantomData;
use core::ops::RangeInclusive;
use tutti_buffers::{
    AmbisonicFormat, AmbisonicNormalization, AmbisonicOrdering, Block, BlockMismatch, ChannelMap,
    Float,
};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{AmbisonicFormatError, AmbisonicRotator as Dsp, Rotation};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation, Samples};

/// The cells an app writes to move an [`AmbisonicRotator`]; clones share the cells.
///
/// The bearing and the roll are clamped to -360 up to 360 degrees and wrapped to -180 up to 180
/// where the node reads them, after the control input has moved them, and the height to -90 up to
/// 90 degrees; the cells keep what was written.
#[derive(Clone, Debug, Controls)]
pub struct AmbisonicRotatorControls {
    /// The bearing the front of the field is carried to, in degrees, counter-clockwise from the
    /// front. A control input adds degrees to it.
    pub azimuth: Param<Azimuth>,
    /// The height the front of the field is carried to, in degrees. A control input adds degrees
    /// to it.
    pub elevation: Param<Elevation>,
    /// The roll of the field about its new front, an arc positive from the left toward the top. A
    /// control input adds degrees to it.
    pub roll: Param<ArcDegrees>,
}

/// A sound field turned: the rotation that carries the front to a direction, after a roll about
/// the front.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the field, of the ambisonic map of the [`AmbisonicFormat`] given to
///    [`new`](Self::new);
/// 2. audio input 1: the bearing control input, mono, an offset in degrees;
/// 3. audio input 2: the height control input, mono, an offset in degrees;
/// 4. audio input 3: the roll control input, mono, an offset in degrees;
/// 5. audio output 0: the turned field, of the field's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Convention
///
/// The field is in the AmbiX convention (ACN order, SN3D or N3D; the encoder's documentation
/// states it). A rotation is block diagonal by degree and each block is orthogonal, so it
/// preserves the energy of every degree and the sum of the squares of the channels of a frame
/// (under SN3D, weighted by `2n + 1` per degree), and the scaling of a degree does not change the
/// block. The roll is an arc ([`ArcDegrees`]), which a whole turn leaves
/// where it was.
///
/// # Controls
///
/// The rotation is aimed at every frame that is a multiple of [`GRID`] (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut),
/// at the angles the controls have at that frame, and the dsp's rotator blends linearly from the
/// matrix it has to the new one in [`GRID`] frames. A blend of two orthogonal
/// matrices is not orthogonal, so the energy dips during a glide and is the input's again once it
/// has arrived. A control input that is NaN or infinite at that frame moves nothing.
///
/// With the control inputs silent the cells are read once a block, at its first such frame, so a
/// write made while a block renders is heard from the next one on.
///
/// # Latency, tail and idle
///
/// The latency and the tail are none. With the field and all three control inputs silent the node
/// reports idle, whether or not a glide has arrived. A write to a cell wakes a skipped node. The
/// first call after a skip moves the rotation on by the frames skipped (`AmbisonicRotator::advance`
/// of the dsp) before it reads a cell, so from that call on the node plays as one called all along
/// does.
///
/// # Example
///
/// ```
/// use tutti_buffers::{AmbisonicFormat, AmbisonicOrder};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::AmbisonicRotator;
/// use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation};
///
/// let format = AmbisonicFormat::ambix(AmbisonicOrder::new(2).unwrap());
/// let front = Direction::new(Azimuth::new(0.0), Elevation::default());
/// let (mut rotator, controls) = AmbisonicRotator::<f32>::new(format, front, ArcDegrees::new(0.0))?;
/// controls.azimuth.store(Azimuth::new(90.0));
/// let (declaration, _processor) = prepare_alone(&mut rotator, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct AmbisonicRotator<F> {
    format: AmbisonicFormat,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
    roll: Param<ArcDegrees>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AmbisonicRotator<F> {
    /// A rotator of `format` that carries the front to `front` after a `roll`, and the cells that
    /// move them.
    ///
    /// # Errors
    ///
    /// [`AmbisonicFormatError`] for a format other than ACN order with SN3D or N3D scaling.
    pub fn new(
        format: AmbisonicFormat,
        front: Direction,
        roll: ArcDegrees,
    ) -> Result<(Self, AmbisonicRotatorControls), AmbisonicFormatError> {
        match (format.ordering(), format.normalization()) {
            (
                AmbisonicOrdering::Acn,
                AmbisonicNormalization::Sn3d | AmbisonicNormalization::N3d,
            ) => {}
            (ordering, normalization) => {
                return Err(AmbisonicFormatError {
                    ordering,
                    normalization,
                });
            }
        }
        let controls = AmbisonicRotatorControls {
            azimuth: Param::new(front.azimuth),
            elevation: Param::new(front.elevation),
            roll: Param::new(roll),
        };
        let node = Self {
            format,
            azimuth: controls.azimuth.clone(),
            elevation: controls.elevation.clone(),
            roll: controls.roll.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

impl<F: Float> Node<F> for AmbisonicRotator<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let map = ChannelMap::Ambisonic(self.format);
        let mut ports = Ports::new();
        let signal = ports.audio_input(map);
        let azimuth =
            Control::declare(&mut ports, self.azimuth.clone(), Offset::Linear, bearings());
        let elevation = Control::declare(
            &mut ports,
            self.elevation.clone(),
            Offset::Linear,
            Elevation::DOWN..=Elevation::UP,
        );
        let roll = Control::declare(&mut ports, self.roll.clone(), Offset::Linear, rolls());
        let out = ports.audio_output(map);
        let order = self.format.order();
        let steer = RotatorSteer {
            dsp: Dsp::new(
                rotation(order, [azimuth.value(), elevation.value(), roll.value()]),
                Samples::new(GRID),
            ),
            azimuth,
            elevation,
            roll,
        };
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
    }
}

/// The rotation of `order` the controls' values `[bearing, height, roll]` give.
fn rotation(order: tutti_buffers::AmbisonicOrder, values: [f64; 3]) -> Rotation {
    Rotation::new(order, direction(values[0], values[1]), roll(values[2]))
}

/// The rolls a control keeps to: a turn either way, as [`bearings`] keeps a bearing.
fn rolls() -> RangeInclusive<ArcDegrees> {
    ArcDegrees::new(-360.0)..=ArcDegrees::new(360.0)
}

/// The roll in degrees as the dsp's arc, wrapped.
fn roll(degrees: f64) -> ArcDegrees {
    ArcDegrees::new(Azimuth::new(degrees).wrap().get())
}

struct RotatorSteer {
    dsp: Dsp,
    azimuth: Control<Azimuth>,
    elevation: Control<Elevation>,
    roll: Control<ArcDegrees>,
}

impl<F: Float> Steer<F, 3> for RotatorSteer {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.azimuth.is_silent(inputs)
            && self.elevation.is_silent(inputs)
            && self.roll.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 3] {
        [
            self.azimuth.value_at(inputs, frame),
            self.elevation.value_at(inputs, frame),
            self.roll.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 3] {
        [
            self.azimuth.value(),
            self.elevation.value(),
            self.roll.value(),
        ]
    }

    fn aim(&mut self, values: [f64; 3]) {
        self.dsp
            .retarget(direction(values[0], values[1]), roll(values[2]));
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
