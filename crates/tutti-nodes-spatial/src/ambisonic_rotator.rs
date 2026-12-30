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
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation, Latency, Samples};

/// The knobs of an [`AmbisonicRotator`].
///
/// Clones are the same knobs. A knob keeps what you wrote, and the node limits or wraps it when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct AmbisonicRotatorControls {
    /// The bearing the front of the field is turned to, counter-clockwise. A control input adds
    /// degrees.
    pub azimuth: Param<Azimuth>,
    /// The height the front of the field is tipped to, -90 to 90 degrees. A control input adds
    /// degrees.
    pub elevation: Param<Elevation>,
    /// The roll about the new front, positive from the left toward the top. A control input adds
    /// degrees.
    pub roll: Param<ArcDegrees>,
}

/// Turns a whole ambisonic sound field, as when a listener's head turns the other way.
///
/// First it rolls the field about its front, then carries the front to a bearing and a height.
///
/// # Examples
///
/// A sound from the front, turned 90 degrees, comes from the left:
///
/// ```
/// use tutti_buffers::{AmbisonicFormat, AmbisonicOrder};
/// use tutti_nodes_spatial::AmbisonicRotator;
/// use tutti_units::{ArcDegrees, Azimuth, Direction, Elevation};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let first_order = AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap());
/// let left = Direction::new(Azimuth::new(90.0), Elevation::default());
/// let (mut rotator, _knobs) =
///     AmbisonicRotator::<f32>::new(first_order, left, ArcDegrees::new(0.0))?;
///
/// let mut rig = NodeRig::prepare(&mut rotator, RenderConfig::default())?;
/// let [field_in, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [field_out] = rig.declaration().audio_outputs().indices()?;
/// // The channels are W, Y, Z, X: a source in front has W and X.
/// rig.audio_input_mut(field_in).plane_mut(0).fill(0.5);
/// rig.audio_input_mut(field_in).plane_mut(3).fill(0.5);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(field_out);
/// assert!((heard.plane(1)[63] - 0.5).abs() < 1e-6); // now it is Y, the left
/// assert!(heard.plane(3)[63].abs() < 1e-6);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the field, with the channels of the format |
/// | audio input 1 | the bearing control input, mono: degrees |
/// | audio input 2 | the height control input, mono: degrees |
/// | audio input 3 | the roll control input, mono: degrees |
/// | audio output 0 | the turned field, with the same channels |
///
/// # Energy while turning
///
/// The field is in the AmbiX convention, as [`AmbisonicEncoder`](crate::AmbisonicEncoder) says. A
/// turn keeps the energy of each degree.
///
/// While it glides to a new turn, the node blends the old matrix into the new one over 16 frames.
/// The energy dips meanwhile and is back once it has arrived.
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once its inputs are silent. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct AmbisonicRotator<F> {
    format: AmbisonicFormat,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
    roll: Param<ArcDegrees>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AmbisonicRotator<F> {
    /// Creates a rotator that turns the front of a `format` field to `front` after a `roll`, and
    /// its knobs.
    ///
    /// See [`AmbisonicRotator`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`AmbisonicFormatError`] for a format other than ACN order with SN3D or N3D scaling.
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
        Ok(ports.finish(Steered::new::<F>(steer, Latency::ZERO, signal, out)))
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
