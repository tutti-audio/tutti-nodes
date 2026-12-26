//! The transient shaper node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    GAIN_RAMP, TransientControls as RunnerControls, TransientShaper as Runner, TransientSignals,
    TransientTimes,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Tail};

/// The frames between two reads of the cells, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The cells an app writes to move a [`TransientShaper`]; clones share the cells.
///
/// Each cell is kept within the dsp's `TransientControls::MAX_AMOUNT`, 24 dB, either way.
/// What a control input adds at a frame is bounded by the dsp's domain and not by the cell's range.
#[derive(Clone, Debug, Controls)]
pub struct TransientControls {
    /// The most the gain adds while the fast envelope is above the slow one, the onset of a note,
    /// in dB. A control input adds dB.
    pub attack: Param<Db>,
    /// The most the gain adds while the fast envelope is below the slow one, the decay of a note
    /// and the room sound, in dB. A control input adds dB.
    pub sustain: Param<Db>,
}

/// A transient shaper over tutti-dsp-dynamics, of a width and a pair of envelope times chosen when
/// it is built: one gain from the loudest channel's fast and slow envelopes, applied to every
/// channel.
///
/// With `f` the fast envelope and `s` the slow one, the gain in dB is `attack * (1 - s / f)` while
/// `f > s`, the onset of a note, `sustain * (1 - f / s)` while `s > f`, its decay, and 0 while they
/// are equal, so a steady level changes nothing and an amount of 0 dB leaves its half of the note
/// alone. Each envelope is a one-pole follower of the level with the time constant of
/// [`TransientTimes`], the fast one short and the slow one long.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. a control input each, mono, for the attack and the sustain, in that order, each an offset in
///    dB added to the amount;
/// 3. audio output 0: the shaped signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing. There is no side chain: the
/// shaper measures its own signal.
///
/// # Controls
///
/// The two amounts take their control inputs at every frame (`TransientSignals`), so an input at
/// audio rate acts per frame. The cells are read at every frame that is a multiple of 16 counted
/// from frame 0 of the graph's outputs, and on the first frame of a node added past frame 0, so the
/// output does not depend on where the blocks were cut; each cell ramps to a new value over 5 ms.
/// The design is made again only when a value moved. A control input is never ramped: it is added
/// to the control at every frame by the dsp runner, which keeps the sum in its own domain, not in
/// the range of the cell. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// There is no latency. With the signal and both control inputs silent for the dsp shaper's tail to
/// 120 dB down (`TransientShaper::tail`: the slower envelope) the node reports idle and clears the
/// shaper's state in that call. While an amount is still ramping the node waits for the ramp, which
/// the clear would cut short. A write to a cell wakes a skipped node (`Processor::wakes`), which
/// moves the amounts on by the frames skipped (`TransientShaper::advance`) before it reads the
/// cell, so from that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{TransientShaper, TransientTimes};
/// use tutti_units::Db;
///
/// let (mut shaper, controls) =
///     TransientShaper::<f32>::new(ChannelMap::STEREO, TransientTimes::default());
/// controls.attack.store(Db::new(6.0));
/// let (declaration, _processor) = prepare_alone(&mut shaper, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct TransientShaper<F> {
    map: ChannelMap,
    times: TransientTimes,
    attack: Param<Db>,
    sustain: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TransientShaper<F> {
    /// A shaper over `map` whose fast and slow envelopes have the time constants of `times`
    /// ([`TransientTimes::default`] is 1 ms and 30 ms), at no change, and the cells that move it.
    #[must_use]
    pub fn new(map: ChannelMap, times: TransientTimes) -> (Self, TransientControls) {
        let controls = TransientControls {
            attack: Param::new(Db::UNITY),
            sustain: Param::new(Db::UNITY),
        };
        let node = Self {
            map,
            times,
            attack: controls.attack.clone(),
            sustain: controls.sustain.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the attack and the sustain, in that order.
fn aim(values: [f64; 2]) -> RunnerControls {
    let [attack, sustain] = values;
    RunnerControls {
        attack: Db::new(attack),
        sustain: Db::new(sustain),
    }
}

impl<F: Float> Node<F> for TransientShaper<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let amount = -RunnerControls::MAX_AMOUNT..=RunnerControls::MAX_AMOUNT;
        let attack = Control::declare(
            &mut ports,
            self.attack.clone(),
            Offset::Linear,
            amount.clone(),
        );
        let sustain = Control::declare(&mut ports, self.sustain.clone(), Offset::Linear, amount);
        let out = ports.audio_output(self.map);
        let designed = [attack.value(), sustain.value()];
        let mut shaper = Runner::new(
            self.map.channels(),
            rate,
            self.times,
            GAIN_RAMP.to_samples_ceil(rate),
        );
        shaper.retarget_clamped(&aim(designed));
        shaper.jump_to_target();
        ports.set_latency(shaper.latency());
        let processor = TransientProcessor {
            shaper,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            attack,
            sustain,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct TransientProcessor<F: Float> {
    shaper: Runner<F>,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    attack: Control<Db>,
    sustain: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TransientProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.shaper.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.attack.is_silent(&inputs)
                && self.sustain.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let values = [self.attack.value(), self.sustain.value()];
                    if self.designed.update(values) {
                        self.shaper.retarget_clamped(&aim(values));
                    }
                    if at_once {
                        self.shaper.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = TransientSignals {
                    attack: self.attack.modulation(&inputs, range.clone()),
                    sustain: self.sustain.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.shaper.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.shaper.tail(Idle::FLOOR));
        }
        // The clear takes a ramp to its aim at once: it waits for the ramp.
        self.idle.set_ramping(self.shaper.is_ramping());
        // Cleared once: `advance` moves the amounts of a cleared shaper on.
        if self
            .idle
            .rest_runner(quiet, frames, &mut self.shaper, |_| false, Runner::reset)
        {
            io.report_idle();
        }
    }
}
