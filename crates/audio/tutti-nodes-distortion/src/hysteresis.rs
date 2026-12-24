//! The hysteresis node.

use crate::GRID;
use crate::stage::Stage;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_nonlinear::{
    Hysteresis as Circuit, HysteresisControls as Aim, HysteresisDrive, HysteresisMaterial,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Samples, Unit};

/// The cell an app writes to move a [`Hysteresis`]; clones share it.
///
/// The cell holds a [`HysteresisDrive`], -24 dB to +18 dB, and what a control input adds stops at
/// those ends.
#[derive(Clone, Debug)]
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

/// The dsp controls for the drive, already kept in its range.
fn aim(drive: f64) -> Aim {
    Aim {
        drive: HysteresisDrive::from_raw(drive),
    }
}

impl<F: Float> Node<F> for Hysteresis<F> {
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
            HysteresisDrive::MIN..=HysteresisDrive::MAX,
        );
        let out = ports.audio_output(self.map);
        let designed = drive.value();
        let mut circuit = Circuit::new(
            self.map.channels(),
            self.material,
            Samples::new(GRID * stage.times()),
        );
        circuit.retarget(&aim(designed));
        circuit.jump_to_target();
        ports.set_latency(stage.latency_with(circuit.latency()));
        let tail = stage.graph_rate_tail(circuit.tail(Idle::FLOOR));
        let processor = HysteresisProcessor {
            circuit,
            stage,
            designed: DesignedValues::new([designed]),
            idle: Idle::new(tail),
            signal,
            drive,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct HysteresisProcessor<F: Float> {
    circuit: Circuit<F>,
    stage: Stage<F>,
    designed: DesignedValues<1>,
    idle: Idle,
    signal: AudioInput,
    drive: Control<HysteresisDrive>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for HysteresisProcessor<F> {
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
        if self.idle.rest(quiet, frames, || {
            self.circuit.reset();
            self.stage.reset();
        }) {
            io.report_idle();
        }
    }
}
