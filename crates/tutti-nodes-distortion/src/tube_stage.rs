//! The tube stage node.

use crate::GRID;
use crate::shaper::{self, Circuit};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{TubeDrive, TubeStage as Dsp, TubeStageControls as Aim};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::Control;
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Samples, Tail, Unit};

/// The cell an app writes to move a [`TubeStage`]; clones share it.
///
/// The cell holds a [`TubeDrive`], -60 dB to +30 dB, and what a control input adds stops at those
/// ends.
#[derive(Clone, Debug, Controls)]
pub struct TubeStageControls {
    /// The gain into the tube in decibels over 1 V a unit of signal. A control input adds
    /// decibels.
    pub drive: Param<TubeDrive>,
}

/// A 12AX7 gain stage over tutti-dsp-nonlinear's `TubeStage` (after Koren 1996), with its output
/// coupling capacitor, of a width chosen when it is built, optionally run at a multiple of the
/// graph's rate.
///
/// At rest the output is 0 and a small signal at 0 dB drive has gain 1. The stage is not odd, so a
/// sine gains even harmonics; the coupling capacitor (a high-pass at 10 Hz) removes the DC they
/// make.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the drive control input, mono, an offset in decibels;
/// 3. audio output 0: the processed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The stage is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the drive at
/// that frame, and the dsp ramps to it in [`GRID`] frames. The aim is made again only when the
/// value moved.
///
/// # Oversampling
///
/// With a factor the stage runs between the up- and down-sampling halves of the half-band
/// oversampler of tutti-dsp-fir (100 dB of stopband, a passband to 0.9 of the Nyquist frequency) at
/// the factor times the graph's rate, so the harmonics above the graph's Nyquist frequency are
/// removed by the down-sampling filter instead of folding.
///
/// # Latency and idle
///
/// The latency is the oversampler's round trip (none without a factor); the stage adds none. The
/// dsp stage outputs exactly 0 at rest, so the node reports idle once the signal and the drive
/// input have been silent for the stage's tail to 120 dB down (`TubeStage::tail`: the coupling
/// capacitor's ring-out, rounded up to the graph's rate, and the half-bands' own ring), and clears
/// the stage and the half-bands in that call. A node first called past frame 0 takes the drive to
/// the cell on that frame; the control input is read from the next multiple of [`GRID`].
///
/// The dsp designs the drive in chunks counted from frame 0 of the graph's outputs: the first call,
/// when it comes after frame 0, and the first call after a skip move the stage on by the frames not
/// called for (`TubeStage::advance`, in frames of the rate it runs at). A write to the cell wakes
/// a skipped node (`Processor::wakes`), which moves the stage on before it reads the cell, so from
/// that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_distortion::{TubeDrive, TubeStage};
/// use tutti_units::Db;
///
/// let (mut tube, controls) = TubeStage::<f32>::new(ChannelMap::MONO, None);
/// controls.drive.store(TubeDrive::new(Db::new(12.0)).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut tube, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct TubeStage<F> {
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    drive: Param<TubeDrive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TubeStage<F> {
    /// A tube stage over `map` at the dsp's default drive (+6 dB), run at `oversampling` times the
    /// graph's rate (`None`: at the graph's rate), and the cell that moves the drive.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        oversampling: Option<OversamplingFactor>,
    ) -> (Self, TubeStageControls) {
        let controls = TubeStageControls {
            drive: Param::new(Aim::DEFAULT.drive),
        };
        let node = Self {
            map,
            oversampling,
            drive: controls.drive.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Circuit<F, 1> for Dsp<F> {
    const TAIL_MOVES: bool = true;

    fn retarget(&mut self, [drive]: [f64; 1]) {
        Dsp::retarget(
            self,
            &Aim {
                drive: TubeDrive::from_raw(drive),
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

impl<F: Float> Node<F> for TubeStage<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let map = self.map;
        shaper::prepare(
            cx,
            map,
            self.oversampling,
            |ports, _| {
                Control::declare(
                    ports,
                    self.drive.clone(),
                    Offset::Linear,
                    TubeDrive::MIN..=TubeDrive::MAX,
                )
            },
            |stage| {
                Dsp::<F>::new(
                    map.channels(),
                    stage.sample_rate(),
                    Samples::new(GRID * stage.times()),
                )
            },
        )
    }
}
