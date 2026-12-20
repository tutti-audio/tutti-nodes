//! The distance node.

use crate::steer::{GRID, Steer, Steered};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_spatial::{Distance as Dsp, DistanceDesign};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, Offset};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Metres, SampleRate, Seconds, Tail};

/// The cell an app writes to move a [`Distance`]; clones share the cell.
///
/// The distance is clamped to 0 up to the design's `max_distance` where the node reads it, after
/// the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug)]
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
/// The distance is aimed at every frame that is a multiple of [`GRID`] (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value the control has at that frame. The dsp reaches it in the design's `glide` frames, or
/// in as many as keep the delay at the design's `slew`, whichever is longer: a moving distance is
/// the Doppler effect. A control input that is NaN or infinite at that frame moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is none: the delay is the effect. The tail is the dsp's (`Distance::tail`) for the
/// distance it moves to or from: the delay and the frames of a read, which are exact, and with an
/// air cutoff the air's ring-out, stated to 60 dB down and taken twice to reach 120 dB down. With
/// the signal and the control input silent for it, and the distance arrived at its aim, the node
/// reports idle and clears the line and the air in that call. The distance has arrived once the
/// longest move the design allows (the farthest distance's delay at the `slew`, or the `glide`,
/// whichever is longer) has had its frames since the last write that moved it. The first call
/// after a skip takes the distance to its aim at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_spatial::DistanceDesign;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_spatial::Distance;
/// use tutti_units::Metres;
///
/// let design = DistanceDesign::new(Metres::new(50.0).unwrap());
/// let (mut distance, controls) =
///     Distance::<f32>::new(ChannelMap::MONO, design, Metres::new(3.43).unwrap());
/// controls.distance.store(Metres::new(10.0).unwrap());
/// let (declaration, _processor) = distance.prepare(&RenderConfig::default())?;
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut dsp = Dsp::<F>::new(self.map.channels(), rate, &self.design)
            .map_err(|error| PrepareError::Failed(Box::new(error)))?;
        let mut ports = Declaration::new();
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
        let steer = DistanceSteer {
            reach: reach(&self.design, rate),
            air: self.design.air_cutoff.is_some(),
            dsp,
            distance,
        };
        Ok((ports, Box::new(Steered::new::<F>(steer, signal, out))))
    }
}

/// The most frames a distance takes to reach any aim: the longer of the design's glide and the
/// frames the delay of the farthest distance takes at the design's slew.
fn reach(design: &DistanceDesign, rate: SampleRate) -> usize {
    let travel = design.max_distance / design.speed;
    let by_slew = Seconds::new(travel.get() / design.slew)
        .to_samples_ceil(rate)
        .get();
    by_slew.max(design.glide.get()).max(GRID)
}

struct DistanceSteer<F: Float> {
    dsp: Dsp<F>,
    distance: Control<Metres>,
    reach: usize,
    air: bool,
}

impl<F: Float> Steer<F, 1> for DistanceSteer<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.distance.is_silent(inputs)
    }

    fn at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.distance.at(inputs, frame)]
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

    fn reach(&self) -> usize {
        self.reach
    }

    fn tail(&self) -> Tail {
        // The delay and the read are exact frames; the air's ring-out is stated to 60 dB.
        if self.air {
            Idle::from_60_db(self.dsp.tail())
        } else {
            self.dsp.tail()
        }
    }

    fn clear(&mut self) {
        self.dsp.reset();
    }
}
