//! The diode clipper node.

use crate::GRID;
use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{ClipperDrive, DiodeClipper as Circuit, DiodeClipperControls as Aim};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Samples, Tail, Unit};

/// The cells an app writes to move a [`DiodeClipper`]; clones share the cells.
///
/// The cutoff is kept from the dsp's `DiodeClipperControls::MIN_CUTOFF` (20 Hz) up to its
/// `MAX_CUTOFF_FRACTION` of the rate the circuit runs at where the node reads it, after the control
/// input has moved it; its cell keeps what was written. The drive's cell holds a [`ClipperDrive`],
/// -60 dB to +60 dB, and what a control input adds stops at those ends.
#[derive(Clone, Debug)]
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

/// The dsp controls for the cutoff and the drive, in that order, each already kept in its range.
fn aim(values: [f64; 2]) -> Aim {
    Aim {
        cutoff: Hz::new(values[0]),
        drive: ClipperDrive::from_raw(values[1]),
    }
}

impl<F: Float> Node<F> for DiodeClipper<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let stage = Stage::<F>::new(
            self.oversampling,
            config.sample_rate(),
            self.map.channels(),
            config.max_block(),
        )?;
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let cutoff = Control::declare(
            &mut ports,
            self.cutoff.clone(),
            Offset::Octaves,
            Aim::MIN_CUTOFF..=Hz::new(Aim::MAX_CUTOFF_FRACTION * stage.rate().get()),
        );
        let drive = Control::declare(
            &mut ports,
            self.drive.clone(),
            Offset::Linear,
            ClipperDrive::MIN..=ClipperDrive::MAX,
        );
        let out = ports.audio_output(self.map);
        let designed = [cutoff.value(), drive.value()];
        let mut circuit = Circuit::new(
            self.map.channels(),
            stage.rate(),
            Samples::new(GRID * stage.times()),
        );
        circuit.retarget_clamped(&aim(designed));
        circuit.jump_to_target();
        ports.set_latency(stage.latency_with(circuit.latency()));
        let processor = DiodeClipperProcessor {
            circuit,
            stage,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            cutoff,
            drive,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct DiodeClipperProcessor<F: Float> {
    circuit: Circuit<F>,
    stage: Stage<F>,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    cutoff: Control<Hz>,
    drive: Control<ClipperDrive>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for DiodeClipperProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self
            .stage
            .runner_frames(self.idle.start_block(first, frames));
        if adding {
            let values = [self.cutoff.value(), self.drive.value()];
            if self.designed.update(values) {
                self.circuit.retarget_clamped(&aim(values));
            }
            self.circuit.jump_to_target();
        }
        // The frames skipped move the ramps and the chunks on, before a woken node reads a cell.
        self.circuit.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.cutoff.is_silent(&inputs)
                && self.drive.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let values = [
                        self.cutoff.value_at(&inputs, start),
                        self.drive.value_at(&inputs, start),
                    ];
                    if self.designed.update(values) {
                        self.circuit.retarget_clamped(&aim(values));
                    }
                }
                let circuit = &mut self.circuit;
                self.stage.run(&input, &mut output, cell.range, |block| {
                    circuit.process(block)
                });
            }
        }
        if quiet {
            self.idle
                .set_tail(self.stage.graph_rate_tail(self.circuit.tail(Idle::FLOOR)));
        }
        if self.idle.rest(quiet, frames, || {
            self.circuit.reset();
            self.stage.reset();
        }) {
            io.report_idle();
        }
    }
}
