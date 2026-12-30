//! The ambisonic encoder node.

use crate::angles::{bearings, direction};
use crate::steer::{GRID, Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{AmbisonicFormat, Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{AmbisonicEncoder as Dsp, Harmonics, HarmonicsError};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Azimuth, Direction, Elevation, Latency, Samples};

/// The knobs of an [`AmbisonicEncoder`]: the direction of the source.
///
/// Clones are the same knobs. A knob keeps what you wrote, and the node limits or wraps it when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct AmbisonicEncoderControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input adds
    /// degrees.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal, -90 to 90 degrees. A control input adds
    /// degrees.
    pub elevation: Param<Elevation>,
}

/// Places a mono source in an ambisonic sound field.
///
/// The field belongs to no speakers. Decode it with an
/// [`AmbisonicDecoder`](crate::AmbisonicDecoder) for the ones you have. The *order* of the format
/// sets how sharp directions are: order `n` has `(n + 1)²` channels.
///
/// # Examples
///
/// A source to the left, at first order. Its four channels are W (everywhere), Y (left), Z (up) and
/// X (front):
///
/// ```
/// use tutti_buffers::{AmbisonicFormat, AmbisonicOrder};
/// use tutti_nodes_spatial::AmbisonicEncoder;
/// use tutti_units::{Azimuth, Direction, Elevation};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let first_order = AmbisonicFormat::ambix(AmbisonicOrder::new(1).unwrap());
/// let left = Direction::new(Azimuth::new(90.0), Elevation::default());
/// let (mut encoder, _knobs) = AmbisonicEncoder::<f32>::new(first_order, left)?;
///
/// let mut rig = NodeRig::prepare(&mut encoder, RenderConfig::default())?;
/// let [source, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [field] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(source).plane_mut(0).fill(0.5);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(field);
/// for (channel, expected) in [0.5, 0.5, 0.0, 0.0].into_iter().enumerate() {
///     assert!((heard.plane(channel)[63] - expected).abs() < 1e-6);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the source, mono |
/// | audio input 1 | the bearing control input, mono: degrees |
/// | audio input 2 | the height control input, mono: degrees |
/// | audio output 0 | the field, with the channels of the format |
///
/// # The AmbiX convention
///
/// Channels are in ACN order, channel `n² + n + m` for degree `n` and index `m` in `-n..=n`. They
/// are real spherical harmonics without the Condon-Shortley phase, scaled SN3D or N3D (SN3D times
/// `sqrt(2n + 1)`). Any other order or scaling is refused.
///
/// At first order a source at bearing `phi` and height `theta` has `y = sin(phi) cos(theta)`,
/// `z = sin(theta)` and `x = cos(phi) cos(theta)` (Nachbar, Zotter, Deleflie and Sontacchi, "AmbiX - A
/// Suggested Ambisonics Format", 2011).
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests once its inputs are silent. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct AmbisonicEncoder<F> {
    format: AmbisonicFormat,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AmbisonicEncoder<F> {
    /// Creates an encoder to `format` with the source at `direction`, and its knobs.
    ///
    /// See [`AmbisonicEncoder`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`HarmonicsError`] for a format other than ACN order with SN3D or N3D scaling, and
    /// for a direction whose bearing is NaN or infinite.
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
        Ok(ports.finish(Steered::new::<F>(steer, Latency::ZERO, signal, out)))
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
