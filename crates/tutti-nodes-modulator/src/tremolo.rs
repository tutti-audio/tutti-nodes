//! The tremolo node.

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
/// signal unchanged. The sine and the triangle start at 0, so the first frame has the gain
/// `1 - |d| / 2`. The output is the modulated signal alone.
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
/// renderer then skips it with exact zeros out. The wave's phase runs with the frames: the first
/// call after a skip takes the effect to its cells' values and moves the wave and the depth ramp
/// on by the frames skipped (`Tremolo::advance`), so honouring a report and dropping it give the
/// same bits. A rate written to the cell while the node is skipped runs the whole skip at the new
/// rate.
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
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let rate = Control::declare(&mut ports, self.rate.clone(), Offset::Octaves, -top..=top);
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            Offset::Linear,
            Bipolar::MIN..=Bipolar::MAX,
        );
        let out = ports.audio_output(self.map);
        let aimed = [rate.value(), depth.value()];
        let tremolo = dsp::Tremolo::new(
            self.map.channels(),
            config.sample_rate(),
            self.wave,
            &aim(aimed),
            Samples::new(GRID),
        );
        ports.set_latency(tremolo.latency());
        let processor = TremoloProcessor {
            tremolo,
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

struct TremoloProcessor {
    tremolo: dsp::Tremolo,
    aimed: Aimed<2>,
    idle: Idle,
    signal: AudioInput,
    rate: Control<Hz>,
    depth: Control<Bipolar>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TremoloProcessor {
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
                    self.tremolo.retarget(&aim(rest));
                    self.tremolo.jump_to_target();
                    self.tremolo.advance(skipped);
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = [self.rate.at(&inputs, start), self.depth.at(&inputs, start)];
                    if self.aimed.moved(values) {
                        self.tremolo.retarget(&aim(values));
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
                    self.tremolo
                        .process(dsp::TremoloSignals { rate, depth }, block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
