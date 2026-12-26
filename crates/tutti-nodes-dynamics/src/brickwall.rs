//! The brickwall node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    Brickwall as Runner, BrickwallControls as RunnerControls, BrickwallSignals, MAX_THRESHOLD,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::Db;

/// The frames between two reads of the cell, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The cell an app writes to move a [`Brickwall`]; clones share the cell.
///
/// The cell is kept from the level of silence (`Db::FLOOR`, -144 dB) up to the dsp's
/// `MAX_THRESHOLD`.
/// What a control input adds at a frame is bounded by the dsp's domain and not by the cell's range.
#[derive(Clone, Debug, Controls)]
pub struct BrickwallControls {
    /// The level no sample passes, in dB: 0 dB is full scale. A control input adds dB.
    pub ceiling: Param<Db>,
}

/// A hard clip at a ceiling over tutti-dsp-dynamics, of a width chosen when it is built: every
/// sample of every channel is limited to `-ceiling..=ceiling` and one under it passes untouched.
///
/// It is a clip, not a limiter: it distorts what is over the ceiling, where a
/// [`Limiter`](crate::Limiter) turns the gain down, and is the stage after a limiter that makes the
/// ceiling a guarantee.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the ceiling control input, mono, an offset added to the ceiling in dB;
/// 3. audio output 0: the clipped signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// A control input is added to the ceiling at every frame (`BrickwallSignals`), so it acts per
/// frame at audio rate. The cell is read at every frame that is a multiple of 16 counted from frame
/// 0 of the graph's outputs, and on the first frame of a node added past frame 0. A control input
/// is never ramped: it is added to the control at every frame by the dsp runner, which keeps the
/// sum in its own domain, not in the range of the cell. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// There is no latency and no tail: a clip has no memory. The node reports idle at the first block
/// in which the signal and the control input are silent, which the dsp states as the tail
/// (`Brickwall::tail` is `Tail::None`). A write to the ceiling wakes a skipped node
/// (`Processor::wakes`), so from that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::Brickwall;
/// use tutti_units::Db;
///
/// let (mut wall, controls) = Brickwall::<f32>::new(ChannelMap::STEREO);
/// controls.ceiling.store(Db::new(-6.0));
/// let (declaration, _processor) = prepare_alone(&mut wall, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Brickwall<F> {
    map: ChannelMap,
    ceiling: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Brickwall<F> {
    /// A brickwall over `map` at 0 dB (full scale), and the cell that moves it.
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, BrickwallControls) {
        let controls = BrickwallControls {
            ceiling: Param::new(Db::UNITY),
        };
        let node = Self {
            map,
            ceiling: controls.ceiling.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the ceiling.
fn aim([ceiling]: [f64; 1]) -> RunnerControls {
    RunnerControls {
        ceiling: Db::new(ceiling),
    }
}

impl<F: Float> Node<F> for Brickwall<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let ceiling = Control::declare(
            &mut ports,
            self.ceiling.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let out = ports.audio_output(self.map);
        let designed = [ceiling.value()];
        let mut wall = Runner::new(self.map.channels());
        wall.retarget_clamped(&aim(designed));
        ports.set_latency(wall.latency());
        let processor = BrickwallProcessor {
            wall,
            designed: DesignedValues::new(designed),
            idle: Idle::new(wall.tail(Idle::FLOOR)),
            signal,
            ceiling,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct BrickwallProcessor<F: Float> {
    wall: Runner<F>,
    designed: DesignedValues<1>,
    idle: Idle,
    signal: AudioInput,
    ceiling: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for BrickwallProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let _ = self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.ceiling.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid || (adding && cell.range.start == 0) {
                    let values = [self.ceiling.value()];
                    if self.designed.update(values) {
                        self.wall.retarget_clamped(&aim(values));
                    }
                }
                let signals = BrickwallSignals {
                    ceiling: self.ceiling.modulation(&inputs, cell.range.clone()),
                };
                run_range(&signal, &mut output, cell.range, |block| {
                    self.wall.process(signals, block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || ()) {
            io.report_idle();
        }
    }
}
