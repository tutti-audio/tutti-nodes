//! The distance node.

use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_spatial::{Distance as Dsp, DistanceDesign};
use tutti_graph_controls::{Control, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Metres, Samples, Tail};

/// The knob of a [`Distance`]. Clones are the same knob.
#[derive(Clone, Debug, Controls)]
pub struct DistanceControls {
    /// How far the source is from the listener, up to the design's `max_distance`. A control input
    /// adds metres.
    pub distance: Param<Metres>,
}

/// Makes a source sound far away: later, quieter and, if you ask, duller.
///
/// The sound is delayed by its travel time, and is 6 dB quieter for each doubling of the distance.
/// While the distance changes the pitch bends, as a passing siren's does (the *Doppler effect*).
///
/// # Examples
///
/// A source 3.43 m away arrives about 10 ms late, at a bit under a third of its level:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_spatial::{Distance, DistanceDesign};
/// use tutti_units::Metres;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let farthest = DistanceDesign::new(Metres::new(50.0).unwrap());
/// let (mut distance, _knobs) =
///     Distance::<f32>::new(ChannelMap::MONO, farthest, Metres::new(3.43).unwrap());
///
/// let mut rig = NodeRig::prepare(&mut distance, RenderConfig::default())?;
/// let [source, _control] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(source).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let heard = rig.audio_output(out).plane(0);
/// assert!(heard[..470].iter().all(|&y| y == 0.0));
/// assert!((heard[511] - 1.0 / 3.43).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the source, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the distance control input, mono: metres |
/// | audio output 0 | the source at the distance, with the same channels |
///
/// # The design
///
/// A [`DistanceDesign`] fixes the farthest distance, the reference distance, the speed of sound, an
/// optional filter for the air, and how fast the distance may change.
///
/// At `r` metres the input is delayed by `r / c`, with `c` the speed, and multiplied by
/// `r_ref / max(r, r_ref)`. Inside the reference distance it gets no louder.
///
/// With an `air_cutoff` the output also goes through a low-pass filter, whose cutoff is
/// `air_cutoff * r_ref / max(r, r_ref)`, at most half the sample rate.
///
/// # Changing the distance
///
/// A new distance is reached in the design's `glide` frames, or in as many as keep the change of
/// delay within its `slew`, whichever is longer. With nothing on the control input, a stored
/// distance is read once a block.
///
/// # Latency, tail and idle
///
/// The node has no latency: the delay is the effect. It rests once the source has been silent for
/// the delay (and the air filter's ring), even if the distance has not arrived. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Distance<F> {
    map: ChannelMap,
    design: DistanceDesign,
    distance: Param<Metres>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Distance<F> {
    /// Creates a source over `map` at `distance`, and the knob that moves it.
    ///
    /// A design that cannot be used (a `slew` that is not above zero, or a farthest distance too
    /// long for a delay line) is refused when the graph prepares the node.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spatial::{Distance, DistanceDesign};
    /// use tutti_units::Metres;
    ///
    /// let design = DistanceDesign::new(Metres::new(50.0).unwrap());
    /// let near = Metres::new(2.0).unwrap();
    /// let (_node, knobs) = Distance::<f32>::new(ChannelMap::MONO, design, near);
    /// assert_eq!(knobs.distance.load(), near);
    /// ```
    #[must_use]
    pub fn new(
        map: ChannelMap,
        design: DistanceDesign,
        distance: Metres,
    ) -> (Self, DistanceControls) {
        let controls = DistanceControls {
            distance: Param::new(distance),
        };
        let node = Self {
            map,
            design,
            distance: controls.distance.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Distance<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut dsp = Dsp::<F>::new(self.map.channels(), rate, &self.design)
            .map_err(|error| PrepareError::Failed(Box::new(error)))?;
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let distance = Control::declare(
            &mut ports,
            self.distance.clone(),
            LinearLaw,
            Metres::MIN..=self.design.max_distance,
        );
        let out = ports.audio_output(self.map);
        dsp.retarget(Metres::clamped(distance.value()));
        dsp.jump_to_target();
        let latency = dsp.latency();
        ports.set_latency(latency);
        let steer = DistanceSteer { dsp, distance };
        Ok(ports.finish(Steered::new::<F>(steer, latency, signal, out)))
    }
}

struct DistanceSteer<F: Float> {
    dsp: Dsp<F>,
    distance: Control<Metres>,
}

impl<F: Float> Steer<F, 1> for DistanceSteer<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.distance.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.distance.value_at(inputs, frame)]
    }

    fn values(&self) -> [f64; 1] {
        [self.distance.value()]
    }

    fn aim(&mut self, values: [f64; 1]) {
        self.dsp.retarget(Metres::clamped(values[0]));
    }

    fn jump(&mut self) {
        self.dsp.jump_to_target();
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.dsp.process(block)
    }

    fn tail(&self) -> Tail {
        self.dsp.tail(Idle::FLOOR)
    }

    fn clear(&mut self) {
        // A reset would end the glide: the source would be at its new distance when the sound
        // comes back. `advance` forgets the lines of a node that is skipped meanwhile.
        if !self.dsp.is_ramping() {
            self.dsp.reset();
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.dsp.advance(frames);
    }
}
