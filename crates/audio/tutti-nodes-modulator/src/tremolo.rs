//! The tremolo node.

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

/// The cells an app writes to move a [`Tremolo`]; clones share the cells.
///
/// The rate is clamped to plus or minus half the sample rate it is prepared for and the depth to
/// `-1..=1`, where the effect reads them, after the control input has moved them; a cell keeps what
/// was written.
#[derive(Clone, Debug)]
pub struct TremoloControls {
    /// How fast the gain swings; a negative rate runs the wave backwards. A control input moves it
    /// in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How far the gain falls below unity: 0 none, 1 down to silence at the trough of the wave, and
    /// a negative depth swings the other way. A control input adds to it.
    pub depth: Param<Bipolar>,
}

/// A tremolo over tutti-dsp-modulator: every channel scaled by one gain that an LFO swings, of a
/// width and a wave chosen when it is built.
///
/// With the depth `d` and the wave `u` in `-1..=1` at a frame the gain is `1 - d (1 - u) / 2` for a
/// positive depth, so it swings between 1 at the crest of the wave and `1 - d` at its trough, and
/// `1 - |d| (1 + u) / 2` for a negative one, which swings the other way. A depth of 0 passes the
/// signal unchanged. The sine and the triangle start at 0, so frame 0 of the graph's outputs has the
/// gain `1 - |d| / 2`, and the wave counts the graph's frames wherever the node was added. The output
/// is the modulated signal alone.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the rate control input, mono, an offset in octaves;
/// 3. audio input 2: the depth control input, mono, an offset added to the depth;
/// 4. audio output 0: the modulated signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The effect is aimed at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value each control has at that frame, so the output is the same bits
/// whatever the renderer's block length. The wave keeps its phase when the rate moves, and the
/// depth reaches a new value in a line over [`GRID`] frames. The effect is aimed again only when a
/// value moved. A rate control input is therefore read at the grid and not at every frame.
///
/// # Latency, tail and idle
///
/// The latency is none and the tail is none: the gain applies to the frame it is computed for. The
/// node reports idle in the first call whose signal and control inputs are all silent, and the
/// renderer then skips it with exact zeros out. A write to a cell wakes a skipped node
/// (`Processor::wakes`), which moves the wave and the depth ramp on by the frames skipped
/// (`Tremolo::advance`), on the values it had, before it reads the cell: from that call on it plays
/// as a node called all along does, so a written rate applies from its own block and a written
/// depth ramps. A node first called past frame 0 of the graph's outputs takes its cells at once, and the frames
/// before it run on them.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_modulator::{LfoWave, Tremolo};
/// use tutti_units::{Bipolar, Hz};
///
/// let (mut tremolo, controls) = Tremolo::<f32>::new(
///     ChannelMap::STEREO,
///     LfoWave::Sine,
///     Hz::new(5.0),
///     Bipolar::new(0.5).unwrap(),
/// );
/// controls.depth.store(Bipolar::new(1.0).unwrap());
/// let (declaration, _processor) = tremolo.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Tremolo<F> {
    map: ChannelMap,
    wave: LfoWave,
    rate: Param<Hz>,
    depth: Param<Bipolar>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Tremolo<F> {
    /// A tremolo over `map` swinging the gain with `wave` at `rate` and `depth`, and the cells
    /// that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        wave: LfoWave,
        rate: Hz,
        depth: Bipolar,
    ) -> (Self, TremoloControls) {
        let controls = TremoloControls {
            rate: Param::new(rate),
            depth: Param::new(depth),
        };
        let node = Self {
            map,
            wave,
            rate: controls.rate.clone(),
            depth: controls.depth.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for a rate and a depth, in that order.
fn aim(values: [f64; 2]) -> dsp::TremoloControls {
    dsp::TremoloControls {
        rate: Hz::new(values[0]),
        depth: Bipolar::clamped(values[1]),
    }
}

impl<F: Float> Node<F> for Tremolo<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let top = nyquist(config.sample_rate());
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let rate = Control::declare(&mut ports, self.rate.clone(), Offset::Octaves, -top..=top);
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            Offset::Linear,
            Bipolar::MIN..=Bipolar::MAX,
        );
        let out = ports.audio_output(self.map);
        let designed = [rate.value(), depth.value()];
        let tremolo = dsp::Tremolo::new(
            self.map.channels(),
            config.sample_rate(),
            self.wave,
            &aim(designed),
            Samples::new(GRID),
        );
        ports.set_latency(tremolo.latency());
        let processor = TremoloProcessor {
            tremolo,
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

struct TremoloProcessor {
    tremolo: dsp::Tremolo,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    rate: Control<Hz>,
    depth: Control<Bipolar>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TremoloProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            let values = [self.rate.value(), self.depth.value()];
            if self.designed.update(values) {
                self.tremolo.retarget(&aim(values));
            }
            self.tremolo.jump_to_target();
        }
        // The wave and the depth ramp run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had.
        self.tremolo.advance(self.idle.start_block(first, frames));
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
                        self.tremolo.retarget(&aim(values));
                    }
                }
                let signals = dsp::TremoloSignals {
                    rate: self.rate.modulation(&inputs, cell.range.clone()),
                    depth: self.depth.modulation(&inputs, cell.range.clone()),
                };
                run_range(&input, &mut output, cell.range, |block| {
                    self.tremolo.process(signals, block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
