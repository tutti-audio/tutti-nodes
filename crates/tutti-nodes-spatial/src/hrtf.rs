//! The binaural HRTF node.

use crate::angles::{bearings, direction};
use crate::steer::{GRID, Steer, Steered};
use std::sync::Arc;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::FftFloat;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{HrtfBinaural, HrtfSet};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Azimuth, Direction, Elevation, Samples, Tail};

/// The cells an app writes to move an [`Hrtf`]; clones share the cells.
///
/// The bearing is clamped to -360 up to 360 degrees and wrapped to -180 up to 180 where the node
/// reads it, after the control input has moved it, and the height to -90 up to 90 degrees; the
/// cells keep what was written.
#[derive(Clone, Debug, Controls)]
pub struct HrtfControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input
    /// adds degrees to it.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal plane in degrees. A control input adds
    /// degrees to it.
    pub elevation: Param<Elevation>,
}

/// A mono source rendered for headphones through measured head-related impulse responses.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the source, mono;
/// 2. audio input 1: the bearing control input, mono, an offset in degrees;
/// 3. audio input 2: the height control input, mono, an offset in degrees;
/// 4. audio output 0: the left and the right ear, stereo.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The source is convolved with the responses of the vertices of the pair or triplet of measured
/// directions the source direction lies in, blended by the coordinates of the direction in that base
/// scaled to sum to 1 (`tutti_dsp_spatial::HrtfBinaural`). A source on a measured direction is that
/// measurement's pair of responses alone. The weights are aimed at every frame that is a multiple
/// of [`GRID`] (counted from frame 0 of the graph's outputs, so the output does not
/// depend on where the blocks were cut) and glide in [`GRID`] frames. A direction no
/// base of the set contains is the measurement nearest it by angle, and every direction has
/// weights (a bearing that is NaN or infinite is the front). A control input that is NaN or
/// infinite at that frame moves nothing.
///
/// The set (`HrtfSet::new`) is for one rate, and `prepare` refuses a graph at another: a
/// [`PrepareError::Failed`] whose source is an
/// [`HrtfRateMismatch`](crate::HrtfRateMismatch).
///
/// # Latency, tail and idle
///
/// The latency is none: the head of every response is a direct filter. The tail is the frames of a
/// response after its first, exact, so with the source and both control inputs silent for it the
/// node reports idle and clears the convolvers in that call, whether or not the weights have
/// arrived at their aims.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the weights and the
/// convolvers on by the frames skipped before it reads a cell, so the output is that of a node
/// called all along. A node first called past frame 0 of the graph's outputs takes its cells'
/// direction at once.
///
/// # Example
///
/// ```
/// use std::sync::Arc;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::{Hrtf, HrtfMeasurement, HrtfSet};
/// use tutti_units::{Azimuth, Direction, Elevation, SampleRate, Samples};
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let loud = [1.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
/// let quiet = [0.5f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
/// let measurements = [
///     HrtfMeasurement { direction: at(30.0), left: &loud, right: &quiet },
///     HrtfMeasurement { direction: at(-30.0), left: &quiet, right: &loud },
/// ];
/// let rate = SampleRate::HZ_48000;
/// let set = Arc::new(HrtfSet::<f32>::new(&measurements, rate, rate, Samples::new(8))?);
/// let (mut hrtf, controls) = Hrtf::new(set, at(30.0));
/// controls.azimuth.store(Azimuth::new(-30.0));
/// let (declaration, _processor) = prepare_alone(&mut hrtf, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Hrtf<F: Float + FftFloat> {
    set: Arc<HrtfSet<F>>,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
}

impl<F: Float + FftFloat> Hrtf<F> {
    /// A renderer of `set` with the source at `direction`, and the cells that move it.
    #[must_use]
    pub fn new(set: Arc<HrtfSet<F>>, direction: Direction) -> (Self, HrtfControls) {
        let controls = HrtfControls {
            azimuth: Param::new(direction.azimuth),
            elevation: Param::new(direction.elevation),
        };
        let node = Self {
            set,
            azimuth: controls.azimuth.clone(),
            elevation: controls.elevation.clone(),
        };
        (node, controls)
    }
}

impl<F: Float + FftFloat> Node<F> for Hrtf<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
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
        let out = ports.audio_output(ChannelMap::STEREO);
        let dsp = HrtfBinaural::new(
            Arc::clone(&self.set),
            cx.config().sample_rate(),
            direction(azimuth.value(), elevation.value()),
            Samples::new(GRID),
        )
        .map_err(PrepareError::failed)?;
        let steer = HrtfSteer {
            dsp,
            azimuth,
            elevation,
        };
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
    }
}

struct HrtfSteer<F: Float + FftFloat> {
    dsp: HrtfBinaural<F>,
    azimuth: Control<Azimuth>,
    elevation: Control<Elevation>,
}

impl<F: Float + FftFloat> Steer<F, 2> for HrtfSteer<F> {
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
        self.dsp.process(block)?;
        // The convolvers keep what they were fed: a NaN or an infinity in the output is passed on
        // and the history that carries it is cleared.
        let (_, output) = block.split();
        if output
            .iter()
            .any(|plane| plane.iter().any(|&x| !Into::<f64>::into(x).is_finite()))
        {
            self.dsp.reset();
        }
        Ok(())
    }

    fn tail(&self) -> Tail {
        self.dsp.tail()
    }

    fn clear(&mut self) {
        self.dsp.reset();
    }

    fn takes_whole_blocks(&self) -> bool {
        // A NaN clears the history after the frames it was in, which should be few.
        false
    }

    fn advance(&mut self, frames: Samples) {
        self.dsp.advance(frames);
    }
}
