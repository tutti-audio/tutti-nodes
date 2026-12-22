//! The ring modulator node.

use crate::{GRID, nyquist};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, SampleRate, Tail};

/// The cell an app writes to move a [`RingModulator`]; clones share the cell.
///
/// The frequency is clamped to `0..=` half the sample rate it is prepared for, where the effect
/// reads it, after the control input has moved it; a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct RingModulatorControls {
    /// The carrier's frequency. A control input moves it in octaves: +1 doubles it.
    pub frequency: Param<Hz>,
}

/// A ring modulator over tutti-dsp-modulator: every channel multiplied by one sine carrier, of a
/// width chosen when it is built.
///
/// For a sine in at `f` the output is `sin(2 pi f n / fs) sin(2 pi fc n / fs)`, which is
/// `1/2 cos(2 pi (f - fc) n / fs) - 1/2 cos(2 pi (f + fc) n / fs)`: the sum and the difference
/// frequencies, each at half the input's amplitude, with neither the carrier nor the input in the
/// output. The channels share one carrier, which is at phase 0 at frame 0 of the graph's outputs
/// wherever the node was added. The output is the modulated
/// signal alone; the blend with the dry input is the graph's mix.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the frequency control input, mono, an offset in octaves;
/// 3. audio output 0: the modulated signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The carrier is aimed at the frequency cell at every frame that is a multiple of [`GRID`],
/// counted from frame 0 of the graph's outputs, and the control input moves it at every frame: each
/// frame of the input is added to the cell's value by its law, and the sum clamped, for that frame's
/// step of the carrier (`RingModulatorSignals`), so a source at audio rate modulates the carrier's
/// frequency. A frame that is not finite moves nothing. A change of frequency, from the cell or
/// the input, bends the carrier's phase slope and never jumps it. The output is the same bits
/// whatever the renderer's block length.
///
/// # Latency, tail and idle
///
/// The latency is none and the tail is none: the modulator has no memory. The node reports idle in
/// the first call whose signal and control input are both silent. The carrier's phase runs with
/// the frames: the first call after a skip takes the frequency to its cell's value and moves the
/// carrier on by the frames skipped (`RingModulator::advance`), so honouring a report and dropping
/// it give the same bits. A frequency written to the cell while the node is skipped runs the
/// whole skip at the new frequency.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_modulator::RingModulator;
/// use tutti_units::Hz;
///
/// let (mut ring, controls) = RingModulator::<f32>::new(ChannelMap::MONO, Hz::new(440.0));
/// controls.frequency.store(Hz::new(1_000.0));
/// let (declaration, _processor) = ring.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct RingModulator<F> {
    map: ChannelMap,
    frequency: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> RingModulator<F> {
    /// A ring modulator over `map` with a carrier at `frequency`, and the cell that moves it.
    #[must_use]
    pub fn new(map: ChannelMap, frequency: Hz) -> (Self, RingModulatorControls) {
        let controls = RingModulatorControls {
            frequency: Param::new(frequency),
        };
        let node = Self {
            map,
            frequency: controls.frequency.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for a frequency.
fn aim(frequency: f64) -> dsp::RingModulatorControls {
    dsp::RingModulatorControls {
        frequency: Hz::new(frequency),
    }
}

impl<F: Float> Node<F> for RingModulator<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate: SampleRate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let frequency = Control::declare(
            &mut ports,
            self.frequency.clone(),
            Offset::Octaves,
            Hz::ZERO..=nyquist(rate),
        );
        let out = ports.audio_output(self.map);
        let aimed = frequency.value();
        let ring = dsp::RingModulator::new(self.map.channels(), rate, &aim(aimed));
        ports.set_latency(ring.latency());
        let processor = RingProcessor {
            ring,
            aimed: Aimed::new([aimed]),
            idle: Idle::new(Tail::None),
            signal,
            frequency,
            out,
        };
        Ok(ports.finish_unwoken(processor))
    }
}

struct RingProcessor {
    ring: dsp::RingModulator,
    aimed: Aimed<1>,
    idle: Idle,
    signal: AudioInput,
    frequency: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for RingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let skipped = self.idle.skipped(first, frames);
        let resumed = self.idle.resumed();
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            let signal_silent = inputs.is_silent(self.signal);
            quiet = signal_silent && self.frequency.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped ran on a silent control input: the carrier is at
                    // the cell's frequency and the skipped frames on.
                    let rest = self.frequency.value();
                    self.ring.retarget(&aim(rest));
                    self.ring.advance(skipped);
                    self.aimed = Aimed::new([rest]);
                }
                if cell.on_grid {
                    let value = self.frequency.value();
                    if self.aimed.moved([value]) {
                        self.ring.retarget(&aim(value));
                    }
                }
                let range = cell.range;
                let frequency = self.frequency.modulation(&inputs, range.clone());
                run_range(&input, &mut output, range.clone(), |block| {
                    self.ring
                        .process(dsp::RingModulatorSignals { frequency }, block)
                });
                if signal_silent {
                    // The product of silence and the carrier is exact zeros, whatever its sign.
                    output.slice_mut(range).silence();
                }
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
