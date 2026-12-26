//! The distance node.

use crate::steer::{Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{Distance as Dsp, DistanceDesign};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Metres, Samples, Tail};

/// The cell an app writes to move a [`Distance`]; clones share the cell.
///
/// The distance is clamped to 0 up to the design's `max_distance` where the node reads it, after
/// the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct DistanceControls {
    /// The distance of the source from the listener. A control input adds metres to it.
    pub distance: Param<Metres>,
}

/// A source at a distance from the listener: the input delayed by the travel time, attenuated by
/// the inverse-distance law and, if the design asks, low-passed by the air.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the source, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the distance control input, mono, an offset in metres added to the distance;
/// 3. audio output 0: the source at the distance, of the source's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// At distance `r` metres and reference distance `r_ref` the output is the input delayed by
/// `r / c` (`c` the design's speed) times the gain `r_ref / max(r, r_ref)`: 6 dB less for each
/// doubling of the distance beyond the reference, and no boost inside it. With an `air_cutoff` in
/// the design the output also passes a one-pole low-pass of DC gain 1 whose cutoff is
/// `air_cutoff * r_ref / max(r, r_ref)`, limited to the Nyquist frequency.
///
/// The distance is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value the control has at that frame. The dsp reaches it in the design's `glide` frames, or
/// in as many as keep the delay at the design's `slew`, whichever is longer: a moving distance is
/// the Doppler effect. A control input that is NaN or infinite at that frame moves nothing.
///
/// With the control inputs silent the cells are read once a block, at its first such frame, so a
/// write made while a block renders is heard from the next one on.
///
/// # Latency, tail and idle
///
/// The latency is none: the delay is the effect. The tail is the dsp's (`Distance::tail`, to 120 dB
/// down) for the distance it moves to or from: the delay and the frames of a read, which are exact,
/// and with an air cutoff the air's ring-out. With the signal and the control input silent for it
/// the node reports idle and clears the line and the air in that call, whether or not the distance
/// has arrived at its aim.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the distance on by the
/// frames skipped before it reads a cell, so the output is that of a node called all along. A node
/// first called past frame 0 of the graph's outputs takes its cell's distance at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_spatial::DistanceDesign;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spatial::Distance;
/// use tutti_units::Metres;
///
/// let design = DistanceDesign::new(Metres::new(50.0).unwrap());
/// let (mut distance, controls) =
///     Distance::<f32>::new(ChannelMap::MONO, design, Metres::new(3.43).unwrap());
/// controls.distance.store(Metres::new(10.0).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut distance, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Distance<F> {
    map: ChannelMap,
    design: DistanceDesign,
    distance: Param<Metres>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Distance<F> {
    /// A source over `map` built for `design`, at `distance`, and the cell that moves the distance.
    ///
    /// A design the dsp refuses (a slew that is not above zero, a farthest distance whose delay
    /// is longer than the longest line) is refused by `prepare`.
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
            Offset::Linear,
            Metres::MIN..=self.design.max_distance,
        );
        let out = ports.audio_output(self.map);
        dsp.retarget(Metres::clamped(distance.value()));
        dsp.jump_to_target();
        ports.set_latency(dsp.latency());
        let steer = DistanceSteer { dsp, distance };
        Ok(ports.finish(Steered::new::<F>(steer, signal, out)))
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
        self.dsp.reset();
    }

    fn advance(&mut self, frames: Samples) {
        self.dsp.advance(frames);
    }
}
