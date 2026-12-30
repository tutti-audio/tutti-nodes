//! The binaural HRTF node.

use crate::angles::{bearings, direction};
use crate::steer::{GRID, Steer, Steered};
use std::sync::Arc;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::FftFloat;
use tutti_dsp_spatial::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_spatial::{HrtfBinaural, HrtfSet};
use tutti_graph_controls::{Control, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Azimuth, Direction, Elevation, Latency, Samples, Tail};

/// The knobs of an [`Hrtf`]: the direction of the source.
///
/// Clones are the same knobs. A knob keeps what you wrote, and the node limits or wraps it when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct HrtfControls {
    /// The bearing of the source in degrees, counter-clockwise from the front. A control input adds
    /// degrees.
    pub azimuth: Param<Azimuth>,
    /// The height of the source above the horizontal, -90 to 90 degrees. A control input adds
    /// degrees.
    pub elevation: Param<Elevation>,
}

/// Places a mono source around a listener wearing headphones.
///
/// It filters the source the way a head and ears would, with responses measured on a real head.
/// These are *head-related impulse responses*, gathered in an [`HrtfSet`].
///
/// # Examples
///
/// A set of two measurements. A source in the direction of the first sounds as it measured:
///
/// ```
/// use std::sync::Arc;
/// use tutti_nodes_spatial::{Hrtf, HrtfMeasurement, HrtfSet};
/// use tutti_units::{Azimuth, Direction, Elevation, SampleRate, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::Frame;
///
/// let at = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let loud = [1.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
/// let soft = [0.5f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
/// let measurements = [
///     HrtfMeasurement { direction: at(30.0), left: &loud, right: &soft },
///     HrtfMeasurement { direction: at(-30.0), left: &soft, right: &loud },
/// ];
/// let rate = SampleRate::HZ_48000;
/// let set = HrtfSet::<f32>::new(&measurements, rate, rate, Samples::new(8))?;
/// let (mut hrtf, _knobs) = Hrtf::new(Arc::new(set), at(30.0));
///
/// let mut rig = NodeRig::prepare(&mut hrtf, RenderConfig::default())?;
/// let [source, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [ears] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(source).plane_mut(0)[0] = 1.0; // a click
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// let heard = rig.audio_output(ears);
/// assert!((heard.plane(0)[0] - 1.0).abs() < 1e-5); // the left ear
/// assert!((heard.plane(1)[0] - 0.5).abs() < 1e-5);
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
/// | audio output 0 | the left and right ear, stereo |
///
/// # Between measurements
///
/// A direction between measured ones blends the two or three around it, with weights that sum to 1.
/// One that nothing surrounds takes the nearest measurement. A new direction is reached in 16
/// frames, and a bearing that is NaN or infinite counts as the front.
///
/// # The set's sample rate
///
/// An [`HrtfSet`] is made for one sample rate. A graph at another refuses the node:
/// a [`PrepareError::Failed`] whose source is an [`HrtfRateMismatch`](crate::HrtfRateMismatch).
///
/// # Latency, tail and idle
///
/// The node has no latency. It rests once the source has been silent for the length of a response.
/// See [Resting and skipping](crate#resting-and-skipping).
///
/// A NaN or an infinity in the output is passed on, and the node then forgets what it heard.
#[derive(Debug)]
pub struct Hrtf<F: Float + FftFloat> {
    set: Arc<HrtfSet<F>>,
    azimuth: Param<Azimuth>,
    elevation: Param<Elevation>,
}

impl<F: Float + FftFloat> Hrtf<F> {
    /// Creates a renderer of `set` with the source at `direction`, and its knobs.
    ///
    /// See [`Hrtf`] for an example.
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
        let azimuth = Control::declare(&mut ports, self.azimuth.clone(), LinearLaw, bearings());
        let elevation = Control::declare(
            &mut ports,
            self.elevation.clone(),
            LinearLaw,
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
        Ok(ports.finish(Steered::new::<F>(steer, Latency::ZERO, signal, out)))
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
        self.dsp.tail(Idle::FLOOR)
    }

    fn clear(&mut self) {
        // A reset would end the blend to a new direction.
        if !StatefulProcessor::is_ramping(&self.dsp) {
            self.dsp.reset();
        }
    }

    fn takes_whole_blocks(&self) -> bool {
        // A NaN clears the history after the frames it was in, which should be few.
        false
    }

    fn advance(&mut self, frames: Samples) {
        self.dsp.advance(frames);
    }
}
