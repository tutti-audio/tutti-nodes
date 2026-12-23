//! The auto-pan node.

use crate::{GRID, nyquist};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_modulator as dsp;
use tutti_dsp_oscillator::LfoWave;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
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
/// the centre at frame 0 of the graph's outputs, where the wave starts wherever the node was added.
/// The output is the panned signal alone.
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
/// Read as the controls of [`Tremolo`](crate::Tremolo) are: the cells aimed at every frame that is
/// a multiple of [`GRID`], with the depth reaching a new value in a line over [`GRID`] frames and
/// the wave keeping its phase when the rate moves, and each control input added at every frame
/// (`AutoPanSignals`).
///
/// # Latency, tail and idle
///
/// The latency is none and the tail is none. The node reports idle in the first call whose
/// signal and control inputs are all silent. A write to a cell wakes it, and it moves its wave and
/// depth ramp on by the frames skipped before it reads the cell, as [`Tremolo`](crate::Tremolo)
/// does (`AutoPan::advance`).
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
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let rate = Control::declare(&mut ports, self.rate.clone(), Offset::Octaves, -top..=top);
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            Offset::Linear,
            Bipolar::MIN..=Bipolar::MAX,
        );
        let out = ports.audio_output(ChannelMap::STEREO);
        let designed = [rate.value(), depth.value()];
        let pan = dsp::AutoPan::new(
            config.sample_rate(),
            self.wave,
            &aim(designed),
            Samples::new(GRID),
        );
        ports.set_latency(pan.latency());
        let processor = AutoPanProcessor {
            pan,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::None),
            signal,
            rate,
            depth,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct AutoPanProcessor {
    pan: dsp::AutoPan,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    rate: Control<Hz>,
    depth: Control<Bipolar>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for AutoPanProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [self.rate.value(), self.depth.value()];
            if self.designed.update(values) {
                self.pan.retarget(&aim(values));
            }
            self.pan.jump_to_target();
        }
        // The wave and the depth ramp run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        self.pan.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.rate.is_silent(&inputs)
                && self.depth.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let values = [self.rate.value(), self.depth.value()];
                    if self.designed.update(values) {
                        self.pan.retarget(&aim(values));
                    }
                }
                let signals = dsp::AutoPanSignals {
                    rate: self.rate.modulation(&inputs, cell.range.clone()),
                    depth: self.depth.modulation(&inputs, cell.range.clone()),
                };
                run_range(&input, &mut output, cell.range, |block| {
                    self.pan.process(signals, block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
