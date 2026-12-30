//! The hysteresis node.

use crate::GRID;
use crate::shaper::{self, Circuit};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_nonlinear::{
    Hysteresis as Dsp, HysteresisControls as Aim, HysteresisDrive, HysteresisMaterial,
};
use tutti_graph_controls::{Control, LinearLaw};
use tutti_graph_idle::Idle;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Samples, Tail, Unit};

/// The knob of a [`Hysteresis`].
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct HysteresisControls {
    /// How strong a magnetic field the signal makes, from -24 to +18 dB. A control input adds
    /// decibels.
    ///
    /// At 0 dB a sample of 1.0 is one unit of the model's field.
    pub drive: Param<HysteresisDrive>,
}

/// The magnetism of tape and transformers, which remembers what came before.
///
/// A magnetic material keeps some of its magnetism when the signal is taken away. So the output for
/// one input value depends on whether the input was rising or falling, which is called
/// *hysteresis*. It gives a soft, thick distortion.
///
/// It follows the Jiles-Atherton model, for the `HysteresisMaterial` you choose. The drive starts
/// at +12 dB.
///
/// # Examples
///
/// After a push, the input returns to zero and the output does not:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_nonlinear::HysteresisMaterial;
/// use tutti_nodes_distortion::Hysteresis;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut tape, _knobs) =
///     Hysteresis::<f32>::new(ChannelMap::MONO, HysteresisMaterial::default(), None);
///
/// let mut rig = NodeRig::prepare(&mut tape, RenderConfig::default())?;
/// let [signal, _drive] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// // Rise to 1, fall back to 0, and stay there.
/// for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///     *x = (1.0 - (i as f32 - 100.0).abs() / 100.0).max(0.0);
/// }
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// assert!(rig.audio_output(out).plane(0)[511] > 0.01); // the material remembers
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the drive control input, mono: decibels |
/// | audio output 0 | the material's magnetism, with the signal's channels |
///
/// The knob and input are read every [`GRID`] samples, and the model glides to the new value.
///
/// # Latency, tail and idle
///
/// The model adds no latency; oversampling adds its filter's. What the material keeps never fades,
/// so the node never rests.
#[derive(Debug)]
pub struct Hysteresis<F> {
    map: ChannelMap,
    material: HysteresisMaterial,
    oversampling: Option<OversamplingFactor>,
    drive: Param<HysteresisDrive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Hysteresis<F> {
    /// Creates a hysteresis stage of `material`, and the knob that sets its drive.
    ///
    /// With `oversampling` of `None` it runs at the graph's rate. See [`Hysteresis`] for an
    /// example.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        material: HysteresisMaterial,
        oversampling: Option<OversamplingFactor>,
    ) -> (Self, HysteresisControls) {
        let controls = HysteresisControls {
            drive: Param::new(Aim::DEFAULT.drive),
        };
        let node = Self {
            map,
            material,
            oversampling,
            drive: controls.drive.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Circuit<F, 1> for Dsp<F> {
    const TAIL_MOVES: bool = false;

    fn retarget(&mut self, [drive]: [f64; 1]) {
        Dsp::retarget(
            self,
            &Aim {
                drive: HysteresisDrive::from_raw(drive),
            },
        );
    }

    fn jump_to_target(&mut self) {
        Dsp::jump_to_target(self);
    }

    fn advance(&mut self, frames: Samples) {
        Dsp::advance(self, frames);
    }

    fn process(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        Dsp::process(self, block)
    }

    fn reset(&mut self) {
        if !self.is_ramping() {
            Dsp::reset(self);
        }
    }

    fn tail(&self) -> Tail {
        Dsp::tail(self, Idle::FLOOR)
    }

    fn latency(&self) -> Latency {
        Dsp::latency(self)
    }
}

impl<F: Float> Node<F> for Hysteresis<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let (map, material) = (self.map, self.material);
        shaper::prepare(
            cx,
            map,
            self.oversampling,
            |ports, _| {
                Control::declare(
                    ports,
                    self.drive.clone(),
                    LinearLaw,
                    HysteresisDrive::MIN..=HysteresisDrive::MAX,
                )
            },
            |stage| Dsp::<F>::new(map.channels(), material, Samples::new(GRID * stage.times())),
        )
    }
}
