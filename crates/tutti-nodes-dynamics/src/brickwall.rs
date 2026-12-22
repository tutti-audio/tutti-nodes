//! The brickwall node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{Brickwall as Runner, BrickwallSignals, MAX_THRESHOLD};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Control, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::Db;

/// The cell an app writes to move a [`Brickwall`]; clones share the cell.
///
/// The ceiling is read where the node's control input has moved it, and kept from the level of
/// silence (`Db::FLOOR`, -144 dB) up to the dsp's `MAX_THRESHOLD`.
#[derive(Clone, Debug)]
pub struct BrickwallControls {
    /// The level no sample passes, in dB: 0 dB is full scale. A control input adds dB, at every
    /// frame.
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
/// The ceiling is read at every frame (`BrickwallSignals`), so a control input at audio rate moves
/// it per frame and a write to the cell is heard from the next block's first frame.
///
/// # Latency, tail and idle
///
/// There is no latency and no tail: a clip has no memory. The node reports idle at the first block
/// in which the signal and the control input are silent, which the dsp states as the tail
/// (`Brickwall::tail` is `Tail::None`).
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_dynamics::Brickwall;
/// use tutti_units::Db;
///
/// let (mut wall, controls) = Brickwall::<f32>::new(ChannelMap::STEREO);
/// controls.ceiling.store(Db::new(-6.0));
/// let (declaration, _processor) = wall.prepare(&RenderConfig::default())?;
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

impl<F: Float> Node<F> for Brickwall<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let ceiling = Control::declare(
            &mut ports,
            self.ceiling.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let out = ports.audio_output(self.map);
        let wall = Runner::new(self.map.channels());
        ports.set_latency(wall.latency());
        let processor = BrickwallProcessor {
            wall,
            ceilings: vec![F::ZERO; config.max_block().get()],
            idle: Idle::new(wall.tail(Idle::FLOOR)),
            signal,
            ceiling,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct BrickwallProcessor<F: Float> {
    wall: Runner<F>,
    /// The ceiling at each frame of the block, in dB.
    ceilings: Vec<F>,
    idle: Idle,
    signal: AudioInput,
    ceiling: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for BrickwallProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.ceiling.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for (frame, ceiling) in self.ceilings[..frames.get()].iter_mut().enumerate() {
                *ceiling = F::from_design(self.ceiling.at(&inputs, frame));
            }
            let signals = BrickwallSignals {
                ceiling: Some(&self.ceilings[..frames.get()]),
            };
            run_range(&signal, &mut output, 0..frames.get(), |block| {
                self.wall.process(signals, block)
            });
        }
        if self.idle.rest(quiet, frames, || ()) {
            io.report_idle();
        }
    }
}
