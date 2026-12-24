//! The tube stage node.

use crate::GRID;
use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{TubeDrive, TubeStage as Circuit, TubeStageControls as Aim};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Samples, Tail, Unit};

/// The cell an app writes to move a [`TubeStage`]; clones share it.
///
/// The cell holds a [`TubeDrive`], -60 dB to +30 dB, and what a control input adds stops at those
/// ends.
#[derive(Clone, Debug)]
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

/// The dsp controls for the drive, already kept in its range.
fn aim(drive: f64) -> Aim {
    Aim {
        drive: TubeDrive::from_raw(drive),
    }
}

impl<F: Float> Node<F> for TubeStage<F> {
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
        let drive = Control::declare(
            &mut ports,
            self.drive.clone(),
            Offset::Linear,
            TubeDrive::MIN..=TubeDrive::MAX,
        );
        let out = ports.audio_output(self.map);
        let designed = drive.value();
        let mut circuit = Circuit::new(
            self.map.channels(),
            stage.rate(),
            Samples::new(GRID * stage.times()),
        );
        circuit.retarget(&aim(designed));
        circuit.jump_to_target();
        ports.set_latency(stage.latency_with(circuit.latency()));
        let processor = TubeStageProcessor {
            circuit,
            stage,
            designed: DesignedValues::new([designed]),
            idle: Idle::new(Tail::Unknown),
            signal,
            drive,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct TubeStageProcessor<F: Float> {
    circuit: Circuit<F>,
    stage: Stage<F>,
    designed: DesignedValues<1>,
    idle: Idle,
    signal: AudioInput,
    drive: Control<TubeDrive>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TubeStageProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self
            .stage
            .runner_frames(self.idle.start_block(first, frames));
        if adding {
            let value = self.drive.value();
            if self.designed.update([value]) {
                self.circuit.retarget(&aim(value));
            }
            self.circuit.jump_to_target();
        }
        // The frames skipped move the ramps and the chunks on, before a woken node reads a cell.
        self.circuit.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.drive.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let value = self.drive.value_at(&inputs, start);
                    if self.designed.update([value]) {
                        self.circuit.retarget(&aim(value));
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
