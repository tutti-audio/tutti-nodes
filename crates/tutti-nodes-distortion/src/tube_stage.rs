//! The tube stage node.

use crate::GRID;
use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_nonlinear::{TubeDrive, TubeStage as Circuit, TubeStageControls as Aim};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Offset};
use tutti_param::Param;
use tutti_units::{Db, Samples};

/// The cell an app writes to move a [`TubeStage`]; clones share it.
///
/// The drive is kept from `TubeDrive::MIN` (-60 dB) up to `TubeDrive::MAX` (+30 dB) where the node
/// reads it, after the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug)]
pub struct TubeStageControls {
    /// The gain into the tube in decibels over 1 V a unit of signal. A control input adds
    /// decibels.
    pub drive: Param<Db>,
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
/// node never reports idle: at rest the dsp stage outputs about -1.3e-12 (the residual of the
/// solve of its bias point), which a skipped call would drop, so a skip would not give the bits of
/// the calls it replaces.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_distortion::TubeStage;
/// use tutti_units::Db;
///
/// let (mut tube, controls) = TubeStage::<f32>::new(ChannelMap::MONO, None);
/// controls.drive.store(Db::new(12.0));
/// let (declaration, _processor) = tube.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct TubeStage<F> {
    map: ChannelMap,
    oversampling: Option<OversamplingFactor>,
    drive: Param<Db>,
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
            drive: Param::new(Aim::DEFAULT.drive.get()),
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
        drive: TubeDrive::clamped(Db::new(drive)),
    }
}

impl<F: Float> Node<F> for TubeStage<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let stage = Stage::<F>::new(
            self.oversampling,
            config.sample_rate(),
            self.map.channels(),
            config.max_block(),
        )?;
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let drive = Control::declare(
            &mut ports,
            self.drive.clone(),
            Offset::Linear,
            TubeDrive::MIN.get()..=TubeDrive::MAX.get(),
        );
        let out = ports.audio_output(self.map);
        let aimed = drive.value();
        let mut circuit = Circuit::new(
            self.map.channels(),
            stage.rate(),
            Samples::new(GRID * stage.times()),
        );
        circuit.retarget(&aim(aimed));
        circuit.jump_to_target();
        ports.set_latency(stage.latency_with(circuit.latency()));
        let processor = TubeStageProcessor {
            circuit,
            stage,
            aimed: Aimed::new([aimed]),
            signal,
            drive,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct TubeStageProcessor<F: Float> {
    circuit: Circuit<F>,
    stage: Stage<F>,
    aimed: Aimed<1>,
    signal: AudioInput,
    drive: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TubeStageProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let (inputs, mut outputs) = io.audio();
        let input = inputs.get(self.signal);
        let mut output = outputs.get_mut(self.out);
        for cell in Grid::new(GRID).cells(first, frames) {
            let start = cell.range.start;
            if cell.on_grid {
                let value = self.drive.at(&inputs, start);
                if self.aimed.moved([value]) {
                    self.circuit.retarget(&aim(value));
                }
            }
            let circuit = &mut self.circuit;
            self.stage.run(&input, &mut output, cell.range, |block| {
                circuit.process(block)
            });
        }
    }
}
