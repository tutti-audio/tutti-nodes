//! The auto-pan node.

use crate::{GRID, nyquist};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_dsp_oscillator::LfoWave;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Bipolar, Hz, Samples, Tail};

/// The cells an app writes to move an [`AutoPan`]; clones share the cells.
///
/// The rate is clamped to plus or minus half the sample rate it is prepared for and the depth to
/// `-1..=1`, where the effect reads them, after the control input has moved them; a cell keeps what
/// was written.
#[derive(Clone, Debug)]
pub struct AutoPanControls {
    /// How fast the position sweeps; a negative rate runs the wave backwards. A control input moves
    /// it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How far the position travels either side of the centre: 0 none, 1 from hard left to hard
    /// right, and a negative depth sweeps the opposite way. A control input adds to it.
    pub depth: Param<Bipolar>,
}

/// An auto-pan over tutti-dsp-modulator: a stereo pair placed between left and right by an LFO, of
/// a wave chosen when it is built.
///
/// The position is `p = depth * u` for the wave `u` in `-1..=1` at a frame, and the left channel is
/// scaled by `cos(pi/4 (1 + p))` and the right by `sin(pi/4 (1 + p))`: the equal-power law of the
/// MIDI Default Pan Formula (RP-036). The squares of the two gains sum to 1 at every position, so
/// a source in both channels keeps its power across the sweep, and each side is `sqrt(1/2)`, -3 dB,
/// at the centre. Position -1 is hard left and 1 is hard right. The sine and the triangle are at
/// the centre at the start. The output is the panned signal alone.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the stereo signal, left then right;
/// 2. audio input 1: the rate control input, mono, an offset in octaves;
/// 3. audio input 2: the depth control input, mono, an offset added to the depth;
/// 4. audio output 0: the panned signal, stereo.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// Read as the controls of [`Tremolo`](crate::Tremolo) are: aimed at every frame that is a
/// multiple of [`GRID`], at the value each control has at that frame, with the depth reaching a new
/// value in a line over [`GRID`] frames and the wave keeping its phase when the rate moves.
///
/// # Latency, tail and idle
///
/// The latency is none and the tail is none. The node reports idle in the first call whose
/// signal and control inputs are all silent and moves its wave on by the frames it was skipped,
/// as [`Tremolo`](crate::Tremolo) does (`AutoPan::advance`).
///
/// # Example
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_modulator::{AutoPan, LfoWave};
/// use tutti_units::{Bipolar, Hz};
///
/// let (mut pan, controls) = AutoPan::<f32>::new(LfoWave::Sine, Hz::new(1.0), Bipolar::MAX);
/// controls.rate.store(Hz::new(0.25));
/// let (declaration, _processor) = pan.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct AutoPan<F> {
    wave: LfoWave,
    rate: Param<Hz>,
    depth: Param<Bipolar>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> AutoPan<F> {
    /// An auto-pan moving the position with `wave` at `rate` and `depth`, and the cells that move
    /// them.
    #[must_use]
    pub fn new(wave: LfoWave, rate: Hz, depth: Bipolar) -> (Self, AutoPanControls) {
        let controls = AutoPanControls {
            rate: Param::new(rate),
            depth: Param::new(depth),
        };
        let node = Self {
            wave,
            rate: controls.rate.clone(),
            depth: controls.depth.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for a rate and a depth, in that order.
fn aim(values: [f64; 2]) -> dsp::AutoPanControls {
    dsp::AutoPanControls {
        rate: Hz::new(values[0]),
        depth: Bipolar::clamped(values[1]),
    }
}

impl<F: Float> Node<F> for AutoPan<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let top = nyquist(config.sample_rate());
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let rate = Control::declare(&mut ports, self.rate.clone(), Offset::Octaves, -top..=top);
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            Offset::Linear,
            Bipolar::MIN..=Bipolar::MAX,
        );
        let out = ports.audio_output(ChannelMap::STEREO);
        let aimed = [rate.value(), depth.value()];
        let pan = dsp::AutoPan::new(
            config.sample_rate(),
            self.wave,
            &aim(aimed),
            Samples::new(GRID),
        );
        ports.set_latency(pan.latency());
        let processor = AutoPanProcessor {
            pan,
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::None),
            signal,
            rate,
            depth,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct AutoPanProcessor {
    pan: dsp::AutoPan,
    aimed: Aimed<2>,
    idle: Idle,
    signal: AudioInput,
    rate: Control<Hz>,
    depth: Control<Bipolar>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for AutoPanProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let skipped = self.idle.skipped(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.rate.is_silent(&inputs)
                && self.depth.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped ran on silent control inputs: the effect is at
                    // the cells' values and its wave is the skipped frames on.
                    let rest = [self.rate.value(), self.depth.value()];
                    self.pan.retarget(&aim(rest));
                    self.pan.jump_to_target();
                    self.pan.advance(skipped);
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = [self.rate.at(&inputs, start), self.depth.at(&inputs, start)];
                    if self.aimed.moved(values) {
                        self.pan.retarget(&aim(values));
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    let zeros = [F::ZERO; GRID];
                    let rate = Modulation {
                        law: Offset::Octaves,
                        frames: &zeros,
                    };
                    let depth = Modulation {
                        law: Offset::Linear,
                        frames: &zeros,
                    };
                    self.pan.process(dsp::AutoPanSignals { rate, depth }, block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
