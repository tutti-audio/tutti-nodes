//! The diode clipper node.

use crate::GRID;
use crate::shaper::{self, Circuit};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{ClipperDrive, DiodeClipper as Dsp, DiodeClipperControls as Aim};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::Control;
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Latency, Samples, Tail, Unit};

/// The cells an app writes to move a [`DiodeClipper`]; clones share the cells.
///
/// The cutoff is kept from the dsp's `DiodeClipperControls::MIN_CUTOFF` (20 Hz) up to its
/// `MAX_CUTOFF_FRACTION` of the rate the circuit runs at where the node reads it, after the control
/// input has moved it; its cell keeps what was written. The drive's cell holds a [`ClipperDrive`],
/// -60 dB to +60 dB, and what a control input adds stops at those ends.
#[derive(Clone, Debug, Controls)]
pub struct DiodeClipperControls {
    /// The corner of the resistor and the capacitor, which a signal too small to switch the diodes
    /// on is low-passed at. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
    /// The gain into the circuit in decibels over 1 V a unit of signal. A control input adds
    /// decibels.
    pub drive: Param<ClipperDrive>,
}

/// A resistor, a capacitor and an antiparallel pair of diodes over tutti-dsp-nonlinear's
/// `DiodeClipper` (after Yeh, Abel and Smith 2007), of a width chosen when it is built, optionally
/// run at a multiple of the graph's rate.
///
/// The output is the capacitor's voltage in volts, 1 V a unit of signal at 0 dB drive, so a driven
/// signal comes out near the diodes' knee, a few hundred millivolts, whatever its level.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the cutoff control input, mono, an offset in octaves;
/// 3. audio input 2: the drive control input, mono, an offset in decibels;
/// 4. audio output 0: the clipped signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The circuit is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame, and the dsp ramps to it in [`GRID`] frames. A control input that is
/// NaN or infinite at that frame moves nothing. The aim is made again only when a value moved.
///
/// # Oversampling
///
/// With a factor the circuit runs between the up- and down-sampling halves of the half-band
/// oversampler of tutti-dsp-fir (100 dB of stopband, a passband to 0.9 of the Nyquist frequency) at
/// the factor times the graph's rate, so the cutoff is the cutoff in hertz at that rate and the
/// harmonics of the diodes above the graph's Nyquist frequency are removed by the down-sampling
/// filter instead of folding.
///
/// # Latency, tail and idle
///
/// The latency is the oversampler's round trip (none without a factor); the circuit adds none. The
/// node reports idle once the signal and both control inputs have been silent for the dsp's
/// ring-out to 120 dB down (`DiodeClipper::tail`, at the targets it is aimed at, in frames of the
/// rate it runs at) plus the oversampler's own ring, and clears the circuit and the half-bands in
/// that call. A node first called past frame 0 takes the circuit to the cells on that frame; a
/// control input is read from the next multiple of [`GRID`].
///
/// The dsp designs its coefficients in chunks counted from frame 0 of the graph's outputs: the
/// first call, when it comes after frame 0, and the first call after a skip move the circuit on by
/// the frames not called for (`DiodeClipper::advance`, in frames of the rate it runs at). A write
/// to a cell wakes a skipped node (`Processor::wakes`), which moves the circuit on before it reads
/// the cell, so from that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_fir::OversamplingFactor;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_distortion::{ClipperDrive, DiodeClipper};
/// use tutti_units::Db;
///
/// let (mut clipper, controls) =
///     DiodeClipper::<f32>::new(ChannelMap::MONO, Some(OversamplingFactor::X2));
/// controls.drive.store(ClipperDrive::new(Db::new(24.0)).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut clipper, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct DiodeClipper<F> {
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    cutoff: Param<Hz>,
    drive: Param<ClipperDrive>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DiodeClipper<F> {
    /// A clipper over `map` at the dsp's default cutoff (5 kHz) and drive (+12 dB), run at
    /// `oversampling` times the graph's rate (`None`: at the graph's rate), and the cells that move
    /// them.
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
        Dsp::reset(self);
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
        shaper::prepare(
            cx,
            map,
            self.oversampling,
            |ports, stage| {
                let cutoff = Control::declare(
                    ports,
                    self.cutoff.clone(),
                    Offset::Octaves,
                    Aim::MIN_CUTOFF..=Hz::new(Aim::MAX_CUTOFF_FRACTION * stage.sample_rate().get()),
                );
                let drive = Control::declare(
                    ports,
                    self.drive.clone(),
                    Offset::Linear,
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
