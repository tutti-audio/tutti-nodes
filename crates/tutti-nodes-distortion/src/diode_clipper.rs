//! The diode clipper node.

use crate::GRID;
use crate::shaper::{self, Circuit};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_nonlinear::{ClipperDrive, DiodeClipper as Dsp, DiodeClipperControls as Aim};
use tutti_graph_controls::{Control, LinearLaw, OctaveLaw};
use tutti_graph_idle::Idle;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Latency, Samples, Tail, Unit};

/// The knobs of a [`DiodeClipper`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct DiodeClipperControls {
    /// Where the circuit's tone control sits: a quiet signal loses the frequencies above this.
    ///
    /// A control input moves it in octaves. The node keeps it from 20 Hz up to a fraction of the
    /// rate the circuit runs at (`DiodeClipperControls::MAX_CUTOFF_FRACTION`).
    pub cutoff: Param<Hz>,
    /// The gain into the circuit, from -60 to +60 dB. A control input adds decibels.
    ///
    /// At 0 dB a sample of 1.0 is 1 volt.
    pub drive: Param<ClipperDrive>,
}

/// The clipping circuit of a distortion pedal: a resistor, a capacitor and two diodes.
///
/// The diodes switch on in both directions at a few hundred millivolts. So a loud signal is
/// squashed to about that height, however loud it was. The output is the voltage on the capacitor,
/// where 1.0 is 1 volt, and is therefore quieter than a driven input.
///
/// The circuit is modelled after Yeh, Abel and Smith (2007). It starts with a cutoff of 5 kHz and a
/// drive of +12 dB.
///
/// # Examples
///
/// Both diodes behave alike, so the output is the mirror image for a mirrored input, and ten times
/// the input gives much less than ten times the output:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_distortion::DiodeClipper;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // What a constant input comes out as.
/// let output_for = |level: f32| -> Result<f32, Box<dyn std::error::Error>> {
///     let (mut clipper, _knobs) = DiodeClipper::<f32>::new(ChannelMap::MONO, None);
///     let mut rig = NodeRig::prepare(&mut clipper, RenderConfig::default())?;
///     let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     rig.audio_input_mut(signal).plane_mut(0).fill(level);
/// #     let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     Ok(rig.audio_output(out).plane(0)[511])
/// };
///
/// let loud = output_for(0.5)?;
/// assert!(loud > 0.1 && loud < 1.0);
/// assert!((output_for(-0.5)? + loud).abs() < 1e-5);
/// assert!(output_for(5.0)? < 2.0 * loud);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the cutoff control input, mono: octaves |
/// | audio input 2 | the drive control input, mono: decibels |
/// | audio output 0 | the result, with the signal's channels |
///
/// The knobs and inputs are read every [`GRID`] samples, and the circuit glides to the new value.
///
/// # Latency, tail and idle
///
/// The circuit adds no latency; oversampling adds its filter's. The node rests after silence, once
/// the circuit and the filter have rung out to 120 dB down.
#[derive(Debug)]
pub struct DiodeClipper<F> {
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    cutoff: Param<Hz>,
    drive: Param<ClipperDrive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DiodeClipper<F> {
    /// Creates a diode clipper and the knobs that move it.
    ///
    /// With `oversampling` of `None` it runs at the graph's rate. See [`DiodeClipper`] for an
    /// example.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        oversampling: Option<OversamplingFactor>,
    ) -> (Self, DiodeClipperControls) {
        let aim = Aim::DEFAULT;
        let controls = DiodeClipperControls {
            cutoff: Param::new(aim.cutoff),
            drive: Param::new(aim.drive),
        };
        let node = Self {
            map,
            oversampling,
            cutoff: controls.cutoff.clone(),
            drive: controls.drive.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Circuit<F, 2> for Dsp<F> {
    const TAIL_MOVES: bool = true;

    fn retarget(&mut self, [cutoff, drive]: [f64; 2]) {
        self.retarget_clamped(&Aim {
            cutoff: Hz::new(cutoff),
            drive: ClipperDrive::from_raw(drive),
        });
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

impl<F: Float> Node<F> for DiodeClipper<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let map = self.map;
        // The dsp clipper has no filter where the highest cutoff is under the lowest.
        let times = self.oversampling.map_or(1, OversamplingFactor::get);
        let top = Aim::MAX_CUTOFF_FRACTION * cx.config().sample_rate().get() * times as f64;
        if top < Aim::MIN_CUTOFF.get() {
            return Err(PrepareError::failed(
                "the sample rate is too low for a diode clipper's cutoff",
            ));
        }
        shaper::prepare(
            cx,
            map,
            self.oversampling,
            |ports, stage| {
                let cutoff = Control::declare(
                    ports,
                    self.cutoff.clone(),
                    OctaveLaw,
                    Aim::MIN_CUTOFF..=Hz::new(Aim::MAX_CUTOFF_FRACTION * stage.sample_rate().get()),
                );
                let drive = Control::declare(
                    ports,
                    self.drive.clone(),
                    LinearLaw,
                    ClipperDrive::MIN..=ClipperDrive::MAX,
                );
                (cutoff, drive)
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
