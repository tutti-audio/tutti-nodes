//! The tube stage node.

use crate::GRID;
use crate::shaper::{self, Circuit};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_nonlinear::{TubeDrive, TubeStage as Dsp, TubeStageControls as Aim};
use tutti_graph_controls::{Control, LinearLaw};
use tutti_graph_idle::Idle;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Latency, Samples, Tail, Unit};

/// The knob of a [`TubeStage`].
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct TubeStageControls {
    /// The gain into the valve, from -60 to +30 dB. A control input adds decibels.
    ///
    /// At 0 dB a sample of 1.0 is 1 volt.
    pub drive: Param<TubeDrive>,
}

/// A valve (tube) amplifier stage, for warm overdrive.
///
/// It models a 12AX7, a common valve of guitar amplifiers, after Koren (1996). A quiet signal at
/// 0 dB of drive passes at its own size. A loud one is bent more on one side than the other, which
/// adds the *even harmonics* associated with valve warmth.
///
/// A high-pass at 10 Hz, like the capacitor at a real stage's output, removes the constant offset
/// that the bending makes. The drive starts at +6 dB.
///
/// # Examples
///
/// A quiet 1 kHz tone at 0 dB of drive keeps its size:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_distortion::{TubeDrive, TubeStage};
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut tube, knobs) = TubeStage::<f32>::new(ChannelMap::MONO, None);
/// knobs.drive.store(TubeDrive::new(Db::new(0.0)).unwrap());
///
/// let mut rig = NodeRig::prepare(&mut tube, RenderConfig::default())?;
/// let [signal, _drive] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut peak = 0.0f32;
/// for block in 0..40 {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///         *x = 0.01 * (std::f32::consts::TAU * ((block * 512 + i) % 48) as f32 / 48.0).sin();
///     }
/// #     let start = OutputFrame::new(Frame::new((block * 512) as u64), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     peak = rig.audio_output(out).plane(0).iter().fold(0.0, |p, x| p.max(x.abs()));
/// }
///
/// assert!((peak - 0.01).abs() < 0.0005);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the drive control input, mono: decibels |
/// | audio output 0 | the result, with the signal's channels |
///
/// The knob and input are read every [`GRID`] samples, and the stage glides to the new value.
///
/// # Latency, tail and idle
///
/// The stage adds no latency; oversampling adds its filter's. It puts out exact zero at rest, and
/// rests after silence once the output high-pass and the filter have rung out to 120 dB down.
#[derive(Debug)]
pub struct TubeStage<F> {
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    drive: Param<TubeDrive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TubeStage<F> {
    /// Creates a tube stage and the knob that sets its drive.
    ///
    /// With `oversampling` of `None` it runs at the graph's rate. See [`TubeStage`] for an example.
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
                    LinearLaw,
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
