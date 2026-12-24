//! The double reed.

use crate::runner::{Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{
    ApexRatio, DoubleReedFlow, HighestPitch, LowestPitch, PressureRecovery, RadiationLoss,
    ReedAperture,
};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Samples, Tail};

/// The cells an app writes to move a [`DoubleReed`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct DoubleReedControls {
    /// The pitch, clamped to the node's lowest up to its highest, and to at most an eighth of the
    /// sample rate. A control input adds octaves to it.
    pub frequency: Param<Hz>,
    /// The reed's opening at rest, how much flow it passes. A control input adds to it.
    pub aperture: Param<ReedAperture>,
    /// The pressure the reed's downstream channel gives back. A control input adds to it.
    pub recovery: Param<PressureRecovery>,
    /// The missing apex as a fraction of the whole cone: the bore's taper. A control input adds to
    /// it.
    pub apex: Param<ApexRatio>,
    /// What the open end radiates. A control input adds to it.
    pub loss: Param<RadiationLoss>,
}

/// A double-reed instrument, over tutti-dsp-waveguide's `DoubleReed`: a double reed on a conical
/// bore, as an oboe or a bassoon is, blown by the pressure on its input.
///
/// # Ports
///
/// 1. audio input 0: the mouth pressure, in units of the reed's closing pressure, mono;
/// 2. audio inputs 1 to 5: the control inputs of the frequency (octaves), the aperture, the
///    recovery, the apex ratio and the radiation loss, mono;
/// 3. audio output 0: the pressure the open end radiates, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and take effect at once. The dsp's
/// `DoubleReed` states the range in which the model sounds its pitch to 3.5 cents.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once its inputs are silent and either the bore is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) has passed,
/// which it clears the bore after. The dsp's figure holds against any passive reed, so it is far
/// longer than the ring-out of this one: the node usually reports by the bore's rest. Once the input has stopped, what it stores is
/// dropped as soon as it cannot reach the floor (the crate's "What a resonator stores"), which
/// for most inputs is far sooner. A NaN or an
/// infinity in the pressure is passed on and the bore is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{DoubleReed, HighestPitch, LowestPitch};
/// use tutti_units::Hz;
///
/// // An oboe's A, at 48 kHz.
/// let lowest = LowestPitch::new(Hz::new(233.0)).unwrap();
/// let highest = HighestPitch::new(Hz::new(1_500.0)).unwrap();
/// let (mut oboe, _controls) = DoubleReed::<f32>::new(Hz::new(440.0), lowest, highest);
/// let (declaration, _processor) = prepare_alone(&mut oboe, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// assert_eq!(declaration.latency().get().get(), 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct DoubleReed<F> {
    lowest: LowestPitch,
    highest: HighestPitch,
    cells: DoubleReedControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DoubleReed<F> {
    /// An instrument at `frequency` built for the pitches from `lowest` to `highest`, and the cells
    /// that move it: the dsp's default reed and bore.
    #[must_use]
    pub fn new(
        frequency: Hz,
        lowest: LowestPitch,
        highest: HighestPitch,
    ) -> (Self, DoubleReedControls) {
        let controls = DoubleReedControls {
            frequency: Param::new(frequency),
            aperture: Param::new(ReedAperture::NEUTRAL),
            recovery: Param::new(PressureRecovery::NEUTRAL),
            apex: Param::new(dsp::DoubleReedControls::DEFAULT.apex),
            loss: Param::new(dsp::DoubleReedControls::DEFAULT.loss),
        };
        let node = Self {
            lowest,
            highest,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for DoubleReed<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let frequency = Control::declare(
            &mut ports,
            self.cells.frequency.clone(),
            Offset::Octaves,
            self.lowest.get()
                ..=Hz::new(
                    self.highest
                        .get()
                        .get()
                        .min(rate.get() / 8.0)
                        .max(self.lowest.get().get()),
                ),
        );
        let aperture = Control::declare(
            &mut ports,
            self.cells.aperture.clone(),
            Offset::Linear,
            ReedAperture::MIN..=ReedAperture::MAX,
        );
        let recovery = Control::declare(
            &mut ports,
            self.cells.recovery.clone(),
            Offset::Linear,
            PressureRecovery::MIN..=PressureRecovery::MAX,
        );
        let apex = Control::declare(
            &mut ports,
            self.cells.apex.clone(),
            Offset::Linear,
            ApexRatio::MIN..=ApexRatio::MAX,
        );
        let loss = Control::declare(
            &mut ports,
            self.cells.loss.clone(),
            Offset::Linear,
            RadiationLoss::MIN..=RadiationLoss::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            frequency.value(),
            aperture.value(),
            recovery.value(),
            apex.value(),
            loss.value(),
        ];
        let mut bore = Bore {
            reed: dsp::DoubleReed::new(self.lowest, self.highest, rate),
            frequency,
            aperture,
            recovery,
            apex,
            loss,
            designed: DesignedValues::new(values),
        };
        bore.reed.retarget(&controls(values));
        Ok(ports.finish(Runner::new(bore, signal, out, cx.config())))
    }
}

fn controls([frequency, aperture, recovery, apex, loss]: [f64; 5]) -> dsp::DoubleReedControls {
    dsp::DoubleReedControls {
        frequency: Hz::new(frequency),
        reed: DoubleReedFlow::new(
            ReedAperture::clamped(aperture),
            PressureRecovery::clamped(recovery),
        ),
        apex: ApexRatio::clamped(apex),
        loss: RadiationLoss::clamped(loss),
    }
}

struct Bore<F: Float> {
    reed: dsp::DoubleReed<F>,
    frequency: Control<Hz>,
    aperture: Control<ReedAperture>,
    recovery: Control<PressureRecovery>,
    apex: Control<ApexRatio>,
    loss: Control<RadiationLoss>,
    designed: DesignedValues<5>,
}

impl<F: Float> Resonator<F> for Bore<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.aperture.is_silent(inputs)
            && self.recovery.is_silent(inputs)
            && self.apex.is_silent(inputs)
            && self.loss.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.aperture.value_at(inputs, frame),
                self.recovery.value_at(inputs, frame),
                self.apex.value_at(inputs, frame),
                self.loss.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.aperture.value(),
                self.recovery.value(),
                self.apex.value(),
                self.loss.value(),
            ],
        };
        if self.designed.update(values) {
            self.reed.retarget(&controls(values));
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.reed.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| self.reed.process(signal))
    }

    fn tail(&self) -> Tail {
        self.reed.tail(Idle::FLOOR)
    }

    fn holds_nothing(&self) -> bool {
        self.reed.tail_now(floor()) == Tail::None
    }

    fn is_at_rest(&self) -> bool {
        self.reed.is_at_rest()
    }

    fn reset(&mut self) {
        self.reed.reset();
    }
}
