//! The leveller node.

use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    ChannelWeights, Leveller as Runner, LevellerControls as RunnerControls, LevellerSignals,
    MAX_THRESHOLD, channel_weights,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, Db, Seconds, Tail};

/// The frames between two reads of the cells, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The cells an app writes to move a [`Leveller`]; clones share the cells.
///
/// Each cell is kept inside its range: the target and the gate from `-MAX_THRESHOLD` to
/// `MAX_THRESHOLD` of the dsp (400 dB), the boost and the cut from 0 to the dsp's
/// `LevellerControls::MAX_RANGE` (60 dB) and the times from zero up.
/// What a control input adds at a frame is bounded by the dsp's domain and not by the cell's range.
#[derive(Clone, Debug, Controls)]
pub struct LevellerControls {
    /// The short-term loudness, in LKFS, the output is moved to. A control input adds dB.
    pub target: Param<Db>,
    /// The most the gain adds, in dB. A control input adds dB.
    pub max_boost: Param<Db>,
    /// The most the gain removes, in dB. A control input adds dB.
    pub max_cut: Param<Db>,
    /// The short-term loudness, in LKFS, under which the gain does not rise: a silence between
    /// programmes is not lifted. A control input adds dB.
    pub gate: Param<Db>,
    /// The time constant of the gain turning down when the programme gets louder. A control input
    /// moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the gain turning up when the programme gets quieter. A control input
    /// moves it in octaves.
    pub release: Param<Seconds>,
}

/// The weights and the channels of a [`Leveller`] disagree in count.
#[derive(Debug)]
struct WeightCount {
    weights: usize,
    channels: usize,
}

impl fmt::Display for WeightCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} channel weights for a signal of {} channels",
            self.weights, self.channels
        )
    }
}

impl core::error::Error for WeightCount {}

/// An automatic gain control over tutti-dsp-dynamics that moves a programme to a target loudness,
/// of a width chosen when it is built: one gain from the short-term loudness of the K-weighted,
/// channel-weighted sum of the input, applied to every channel.
///
/// At each hop of 100 ms the leveller reads the loudness of the last 3 s of its input as
/// ITU-R BS.1770 does and aims the gain at `target - loudness` within the boost and the cut; the
/// gain moves toward its aim in dB with the attack while it falls and the release while it rises, and
/// does not rise while the loudness is under the gate or before the first reading. The gain lags
/// the programme, as the loudness it measures is of the signal being shaped.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. a control input each, mono, for the target, the boost, the cut, the gate, the attack and the
///    release, in that order, each an offset in the unit [`LevellerControls`] names;
/// 3. audio output 0: the levelled signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing. There is no side chain: the
/// leveller measures its own signal.
///
/// # Controls
///
/// The six controls take their control inputs at every frame (`LevellerSignals`), so an input at
/// audio rate acts per frame. The cells are read at every frame that is a multiple of 16 counted
/// from frame 0 of the graph's outputs, and on the first frame of a node added past frame 0, so the
/// output does not depend on where the blocks were cut. The design is made again only when a value
/// moved. A control input is never ramped: it is added to the control at every frame by the dsp
/// runner, which keeps the sum in its own domain, not in the range of the cell. A frame that is not
/// finite moves nothing.
///
/// # Latency, tail and idle
///
/// There is no latency. A gain that a programme cut stays where it is while the input is silent,
/// because silence is under every gate. A leveller whose gain is at 0 dB reports idle once the
/// signal and every control input have been silent for the dsp leveller's tail to 120 dB down
/// (`Leveller::tail`: the 3 s window emptying, or the release of a gain over its aim), and clears
/// the leveller in that call. One whose gain is elsewhere keeps it, and reports idle once the dsp
/// leveller says it is at rest (`Leveller::is_at_rest`: its window of 3 s holds only silence, the
/// weighting has rung out and the gain has come to its aim); a write to a cell wakes it
/// (`Processor::wakes`), and it moves its hop on by the frames skipped (`Leveller::advance`) before
/// it reads the cell, so from that call on it plays as a node called all along does. In `f32` the
/// weighting's ring is not counted out for minutes, so a cut leveller in `f32` does not report in
/// practice. The first call of all moves the hop on by the frames of the graph's outputs before it,
/// so the hops fall on the same frames wherever the node was added.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::Leveller;
/// use tutti_units::Db;
///
/// let (mut leveller, controls) = Leveller::<f32>::new(ChannelMap::STEREO);
/// controls.target.store(Db::new(-16.0));
/// let (declaration, _processor) = prepare_alone(&mut leveller, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 7);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Leveller<F> {
    map: ChannelMap,
    weights: Option<ChannelWeights>,
    cells: LevellerControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Leveller<F> {
    /// A leveller over `map` whose channels weigh by the speakers of its sound system (ITU-R
    /// BS.1770-5, Annex 3: the low-frequency channel counts for nothing and a side speaker 1.41),
    /// at -23 LKFS, up to 12 dB of boost and 12 dB of cut, a gate at -50 LKFS, an attack of 0.5 s
    /// and a release of 2 s, and the cells that move them.
    ///
    /// A map that is not a sound system's speakers (a discrete or an ambisonic map) has no weights;
    /// [`prepare`](Node::prepare) refuses it, and [`with_weights`](Self::with_weights) takes the weights
    /// of such a map.
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, LevellerControls) {
        Self::with_optional_weights(map, None)
    }

    /// A leveller over `map` whose channels weigh as `weights` say, in channel order, with the
    /// controls of [`new`](Self::new). [`prepare`](Node::prepare) refuses weights of another count
    /// than the map's channels.
    #[must_use]
    pub fn with_weights(map: ChannelMap, weights: ChannelWeights) -> (Self, LevellerControls) {
        Self::with_optional_weights(map, Some(weights))
    }

    fn with_optional_weights(
        map: ChannelMap,
        weights: Option<ChannelWeights>,
    ) -> (Self, LevellerControls) {
        let defaults = RunnerControls::default();
        let controls = LevellerControls {
            target: Param::new(defaults.target),
            max_boost: Param::new(defaults.max_boost),
            max_cut: Param::new(defaults.max_cut),
            gate: Param::new(defaults.gate),
            attack: Param::new(defaults.times.attack()),
            release: Param::new(defaults.times.release()),
        };
        let node = Self {
            map,
            weights,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the target, boost, cut, gate, attack and release, in that order.
fn aim(values: [f64; 6]) -> RunnerControls {
    let [target, max_boost, max_cut, gate, attack, release] = values;
    RunnerControls {
        target: Db::new(target),
        max_boost: Db::new(max_boost),
        max_cut: Db::new(max_cut),
        gate: Db::new(gate),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
    }
}

impl<F: Float> Node<F> for Leveller<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let weights = match &self.weights {
            Some(weights) => weights.clone(),
            None => channel_weights(&self.map).map_err(PrepareError::failed)?,
        };
        let channels = self.map.channels().count();
        if weights.as_slice().len() != channels {
            return Err(PrepareError::failed(WeightCount {
                weights: weights.as_slice().len(),
                channels,
            }));
        }
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let cells = &self.cells;
        let level = -MAX_THRESHOLD..=MAX_THRESHOLD;
        let range = Db::UNITY..=RunnerControls::MAX_RANGE;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let target = Control::declare(
            &mut ports,
            cells.target.clone(),
            Offset::Linear,
            level.clone(),
        );
        let max_boost = Control::declare(
            &mut ports,
            cells.max_boost.clone(),
            Offset::Linear,
            range.clone(),
        );
        let max_cut = Control::declare(&mut ports, cells.max_cut.clone(), Offset::Linear, range);
        let gate = Control::declare(&mut ports, cells.gate.clone(), Offset::Linear, level);
        let attack = Control::declare(
            &mut ports,
            cells.attack.clone(),
            Offset::Octaves,
            seconds.clone(),
        );
        let release = Control::declare(&mut ports, cells.release.clone(), Offset::Octaves, seconds);
        let out = ports.audio_output(self.map);
        let designed = [
            target.value(),
            max_boost.value(),
            max_cut.value(),
            gate.value(),
            attack.value(),
            release.value(),
        ];
        let mut leveller =
            Runner::new(cx.config().sample_rate(), &weights).map_err(PrepareError::failed)?;
        leveller.retarget_clamped(&aim(designed));
        ports.set_latency(leveller.latency());
        let processor = LevellerProcessor {
            leveller,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            target,
            max_boost,
            max_cut,
            gate,
            attack,
            release,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct LevellerProcessor<F: Float> {
    leveller: Runner<F>,
    designed: DesignedValues<6>,
    idle: Idle,
    signal: AudioInput,
    target: Control<Db>,
    max_boost: Control<Db>,
    max_cut: Control<Db>,
    gate: Control<Db>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for LevellerProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.leveller.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.target.is_silent(&inputs)
                && self.max_boost.is_silent(&inputs)
                && self.max_cut.is_silent(&inputs)
                && self.gate.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid || (adding && start == 0) {
                    let values = [
                        self.target.value(),
                        self.max_boost.value(),
                        self.max_cut.value(),
                        self.gate.value(),
                        self.attack.value(),
                        self.release.value(),
                    ];
                    if self.designed.update(values) {
                        self.leveller.retarget_clamped(&aim(values));
                        // The gain can aim elsewhere for the new values.
                        self.idle.end_report();
                    }
                }
                let range = cell.range;
                let signals = LevellerSignals {
                    target: self.target.modulation(&inputs, range.clone()),
                    max_boost: self.max_boost.modulation(&inputs, range.clone()),
                    max_cut: self.max_cut.modulation(&inputs, range.clone()),
                    gate: self.gate.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.leveller.process(signals, block)
                });
            }
        }
        // A gain a programme cut stays cut through silence, where the cleared leveller would start
        // from 0 dB: a leveller at 0 dB is cleared when its tail has run, and one that is not
        // reports when the runner says it is at rest, and is not cleared.
        if quiet {
            let tail = if self.leveller.gain().get() == 0.0 {
                self.leveller.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.leveller,
            Runner::is_at_rest,
            Runner::reset,
        ) {
            io.report_idle();
        }
    }
}
