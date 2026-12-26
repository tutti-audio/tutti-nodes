//! The hysteresis node.

use crate::GRID;
use crate::shaper::{self, Circuit};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{
    Hysteresis as Dsp, HysteresisControls as Aim, HysteresisDrive, HysteresisMaterial,
};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::Control;
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Samples, Tail, Unit};

/// The cell an app writes to move a [`Hysteresis`]; clones share it.
///
/// The cell holds a [`HysteresisDrive`], -24 dB to +18 dB, and what a control input adds stops at
/// those ends.
#[derive(Clone, Debug, Controls)]
pub struct HysteresisControls {
    /// The field into the material in decibels over one unit of the model's field scale per unit
    /// of signal. A control input adds decibels.
    pub drive: Param<HysteresisDrive>,
}

/// The Jiles-Atherton model of magnetic hysteresis over tutti-dsp-nonlinear's `Hysteresis`, of a
/// material and a width chosen when it is built, optionally run at a multiple of the graph's rate.
///
/// The output depends on the history of the input: the material keeps the magnetization it was
/// left at, so the same input value gives a different output on a rising and a falling stretch
/// (the loop), and a signal that stops leaves a remanence.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the drive control input, mono, an offset in decibels;
/// 3. audio output 0: the magnetization, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The material is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of
/// the graph's outputs, so the output does not depend on where the blocks were cut), at the drive
/// at that frame, and the dsp ramps to it in [`GRID`] frames. The aim is made again only when the
/// value moved.
///
/// # Oversampling
///
/// With a factor the material runs between the up- and down-sampling halves of the half-band
/// oversampler of tutti-dsp-fir (100 dB of stopband, a passband to 0.9 of the Nyquist frequency) at
/// the factor times the graph's rate, so the harmonics above the graph's Nyquist frequency are
/// removed by the down-sampling filter instead of folding.
///
/// # Latency, tail and idle
///
/// The latency is the oversampler's round trip (none without a factor); the material adds none.
/// The dsp's tail is `Tail::Unbounded` (`Hysteresis::tail`: the remanence it was left at holds for
/// ever), so the node never reports idle.
///
/// The dsp designs the drive in chunks counted from frame 0 of the graph's outputs: a first call
/// that comes after frame 0 moves the material, at rest, on by the frames before it
/// (`Hysteresis::advance`, in frames of the rate it runs at).
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_nonlinear::HysteresisMaterial;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_distortion::{Hysteresis, HysteresisDrive};
/// use tutti_units::Db;
///
/// let (mut tape, controls) =
///     Hysteresis::<f32>::new(ChannelMap::MONO, HysteresisMaterial::default(), None);
/// controls.drive.store(HysteresisDrive::new(Db::new(6.0)).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut tape, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Hysteresis<F> {
    map: ChannelMap,
    material: HysteresisMaterial,
    oversampling: Option<OversamplingFactor>,
    drive: Param<HysteresisDrive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Hysteresis<F> {
    /// A hysteresis stage of `material` over `map` at the dsp's default drive (+12 dB), run at
    /// `oversampling` times the graph's rate (`None`: at the graph's rate), and the cell that moves
    /// the drive.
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
        Dsp::reset(self);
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
                    Offset::Linear,
                    HysteresisDrive::MIN..=HysteresisDrive::MAX,
                )
            },
            |stage| Dsp::<F>::new(map.channels(), material, Samples::new(GRID * stage.times())),
        )
    }
}
