//! The free-running LFO node.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator::{self as dsp, LfoWave};
use tutti_graph_node::{AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_param::Param;
use tutti_units::{Hz, SampleRate, Samples};

/// The cell an app writes to move an [`Lfo`]; clones share it.
#[derive(Clone, Debug)]
pub struct LfoControls {
    /// How many cycles a second the wave goes through; a negative rate runs it backwards. A control
    /// input moves it in octaves: +1 doubles it. The node reads it clamped to plus or minus half
    /// the sample rate, and the wave advances by just under half a cycle a frame at most.
    pub rate: Param<Hz>,
}

/// A free-running low-frequency oscillator over `tutti_dsp_oscillator::Lfo`: a control signal in
/// `-1..=1`, of a wave chosen when it is built.
///
/// The sine and the triangle start at 0 and rise, the square and the saws start at the end of a
/// jump, and the jumps are band-limited as the dsp does it. The wave counts the graph's frames: its
/// phase is 0 at frame 0 of the graph's outputs, wherever the node was added. It follows no
/// transport. A depth is a gain on the output, which is the graph's to add.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the rate control input, mono, an offset in octaves;
/// 2. audio output 0: the wave, mono.
///
/// There is no signal input and the node has no latency.
///
/// # Controls
///
/// The rate is taken at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value the control has at that frame; the wave keeps its phase when the
/// rate moves. A node first called past frame 0 takes its rate at once and runs the frames before
/// it at that rate.
///
/// # Idle
///
/// The node is a generator and never reports idle: the renderer calls it in every block.
///
/// # Example
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_modulation::{Lfo, LfoWave};
/// use tutti_units::Hz;
///
/// let (mut lfo, controls) = Lfo::<f32>::new(LfoWave::Sine, Hz::new(5.0));
/// controls.rate.store(Hz::new(2.0));
/// let (declaration, _processor) = lfo.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Lfo<F> {
    wave: LfoWave,
    rate: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Lfo<F> {
    /// An LFO of `wave` at `rate`, and the cell that moves the rate.
    #[must_use]
    pub fn new(wave: LfoWave, rate: Hz) -> (Self, LfoControls) {
        let controls = LfoControls {
            rate: Param::new(rate),
        };
        let node = Self {
            wave,
            rate: controls.rate.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Lfo<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let sample_rate = config.sample_rate();
        let top = Hz::new(sample_rate.get() / 2.0);
        let mut ports = Ports::new();
        let rate = Control::declare(&mut ports, self.rate.clone(), Offset::Octaves, -top..=top);
        let out = ports.audio_output(ChannelMap::MONO);
        let designed = rate.value();
        let processor = LfoProcessor {
            lfo: dsp::Lfo::new(self.wave, Hz::new(designed), sample_rate),
            sample_rate,
            designed: DesignedValues::new([designed]),
            started: false,
            rate,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct LfoProcessor {
    lfo: dsp::Lfo,
    sample_rate: SampleRate,
    designed: DesignedValues<1>,
    started: bool,
    rate: Control<Hz>,
    out: AudioOutput,
}

impl LfoProcessor {
    fn aim(&mut self, rate: f64) {
        if self.designed.update([rate]) {
            self.lfo.retarget(Hz::new(rate), self.sample_rate);
        }
    }
}

impl<F: Float> Processor<F> for LfoProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        if !self.started {
            self.started = true;
            self.aim(self.rate.value());
            // The frames before the first call have run at the rate of that call.
            self.lfo.advance(Samples::new(
                usize::try_from(first.get()).unwrap_or(usize::MAX),
            ));
        }
        let (inputs, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.out);
        for cell in Grid::new(GRID).cells(first, frames) {
            if cell.on_grid {
                let rate = self.rate.value_at(&inputs, cell.range.start);
                self.aim(rate);
            }
            for y in &mut output.plane_mut(0)[cell.range] {
                *y = F::from_design(self.lfo.value().get());
                self.lfo.advance(Samples::new(1));
            }
        }
    }
}
