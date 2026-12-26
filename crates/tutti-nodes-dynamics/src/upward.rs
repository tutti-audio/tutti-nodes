//! The upward compressor and the upward expander nodes.

use crate::key::{KeyFilterCells, KeyFilterPorts, key_filter};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    Dynamics, DynamicsControls, DynamicsSignals, GAIN_RAMP, GainCurve, MAX_MAKEUP, MAX_RANGE,
    MAX_THRESHOLD, UpwardCompressorCurve, UpwardExpanderCurve,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
    RenderConfig,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Seconds, Tail};

/// The frames between two reads of the cells and the control inputs of the ratio and the range, at
/// every frame that is a multiple of it.
const GRID: usize = 16;

/// The cells an app writes to move an [`UpwardCompressor`] or an [`UpwardExpander`]; clones share
/// the cells.
///
/// Each cell is kept inside its range: the threshold from the level of silence (`Db::FLOOR`,
/// -144 dB) up to the dsp's `MAX_THRESHOLD`, the ratio from 1 up, the times from zero up, the makeup
/// within the dsp's `MAX_MAKEUP` either way and the range from 0 up to the dsp's `MAX_RANGE`, these
/// last two with their control inputs where they are read on the grid (the ratio and the range). What
/// the other control inputs add is bounded by the dsp's domain and not by these ranges.
#[derive(Clone, Debug, Controls)]
pub struct UpwardControls {
    /// The level the curve acts from, in dB: an upward compressor lifts the levels under it, an
    /// upward expander the levels over it. A control input adds dB.
    pub threshold: Param<Db>,
    /// The ratio, 1 (none) and up. A control input moves it in octaves: +1 doubles it.
    pub ratio: Param<CompressionRatio>,
    /// The time constant of the gain moving away from 0 dB. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the gain moving back to 0 dB. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// The gain added after the curve's, in dB. A control input adds dB.
    pub makeup: Param<Db>,
    /// The most the curve lifts a level, in dB, 0 or more. A control input adds dB.
    pub range: Param<Db>,
}

/// A curve the node builds from a threshold, a ratio and a range, with a hard knee.
trait Lift: GainCurve + Send + 'static {
    fn lift(threshold: Db, ratio: CompressionRatio, range: Db) -> Self;
}

impl Lift for UpwardCompressorCurve {
    fn lift(threshold: Db, ratio: CompressionRatio, range: Db) -> Self {
        Self::clamped(threshold, Some(ratio), Db::UNITY, range)
    }
}

impl Lift for UpwardExpanderCurve {
    fn lift(threshold: Db, ratio: CompressionRatio, range: Db) -> Self {
        Self::clamped(threshold, ratio, Db::UNITY, range)
    }
}

/// The cells and the shape the two nodes share.
#[derive(Debug)]
struct Cells {
    map: ChannelMap,
    key: Key,
    cells: UpwardControls,
    filter: Option<KeyFilterCells>,
}

impl Cells {
    fn new(map: ChannelMap, key: Key, threshold: Db) -> (Self, UpwardControls) {
        let controls = UpwardControls {
            threshold: Param::new(threshold),
            ratio: Param::new(CompressionRatio::clamped(2.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            makeup: Param::new(Db::new(0.0)),
            range: Param::new(Db::new(12.0)),
        };
        let cells = Self {
            map,
            key,
            cells: controls.clone(),
            filter: None,
        };
        (cells, controls)
    }

    fn prepare<F: Float, C: Lift>(
        &self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let cells = &self.cells;
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let threshold = Control::declare(
            &mut ports,
            cells.threshold.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = Control::declare(
            &mut ports,
            cells.ratio.clone(),
            Offset::Octaves,
            CompressionRatio::MIN..=CompressionRatio::MAX,
        );
        let attack = Control::declare(
            &mut ports,
            cells.attack.clone(),
            Offset::Octaves,
            seconds.clone(),
        );
        let release = Control::declare(&mut ports, cells.release.clone(), Offset::Octaves, seconds);
        let makeup = Control::declare(
            &mut ports,
            cells.makeup.clone(),
            Offset::Linear,
            -MAX_MAKEUP..=MAX_MAKEUP,
        );
        let range = Control::declare(
            &mut ports,
            cells.range.clone(),
            Offset::Linear,
            Db::UNITY..=MAX_RANGE,
        );
        let filter = self
            .filter
            .as_ref()
            .map(|f| f.declare::<F>(&mut ports, rate));
        let out = ports.audio_output(self.map);
        let [cutoff, quality] = filter.as_ref().map_or([0.0; 2], KeyFilterPorts::values);
        let designed = [
            threshold.value(),
            ratio.value(),
            attack.value(),
            release.value(),
            makeup.value(),
            range.value(),
            cutoff,
            quality,
        ];
        let mut dynamics = Dynamics::new(
            self.map.channels(),
            rate,
            GAIN_RAMP.to_samples_ceil(rate),
            C::lift(Db::UNITY, CompressionRatio::MIN, Db::UNITY),
        );
        let controls = aim::<C>(designed, filter.as_ref());
        dynamics.retarget_clamped(&controls);
        dynamics.jump_to_target();
        ports.set_latency(dynamics.latency());
        let processor = UpwardProcessor {
            dynamics,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            key,
            threshold,
            ratio,
            attack,
            release,
            makeup,
            range,
            filter,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// The dsp controls for the threshold, ratio, attack, release, makeup, range and the key filter's
/// cutoff and quality, in that order.
fn aim<C: Lift>(values: [f64; 8], filter: Option<&KeyFilterPorts>) -> DynamicsControls<C> {
    let [
        threshold,
        ratio,
        attack,
        release,
        makeup,
        range,
        cutoff,
        quality,
    ] = values;
    let curve = C::lift(
        Db::new(threshold),
        CompressionRatio::clamped(ratio),
        Db::new(range),
    );
    let mut controls = DynamicsControls::new(curve);
    controls.times = Ballistics::clamped(Seconds::new(attack), Seconds::new(release));
    controls.makeup = Db::new(makeup);
    controls.key_filter = key_filter(filter, [cutoff, quality]);
    controls
}

/// A feed-forward upward compressor over tutti-dsp-dynamics, of a width and a key chosen when it
/// is built, with a hard knee: the levels under the threshold are lifted toward it, by
/// `(1 - 1/ratio)` dB for each dB they are under, and by no more than the range.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1, only with [`Key::SideChain`]: the key, of the signal's map;
/// 3. a control input each, mono, for the threshold, the ratio, the attack, the release, the makeup
///    and the range, in that order, each an offset in the unit [`UpwardControls`] names, and after
///    them, only with [`with_key_filter`](Self::with_key_filter), one for the key filter's cutoff
///    and one for its quality ([`KeyFilterControls`]);
/// 4. audio output 0: the lifted signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The threshold, the makeup and the times take their control inputs at every frame
/// (`DynamicsSignals`), so an input at audio rate acts per frame. The cells, and the control inputs
/// of the ratio and the range, are read at every frame that is a multiple of 16 counted from frame
/// 0 of the graph's outputs, and on the first frame of a node added past frame 0, so the output
/// does not depend on where the blocks were cut; the makeup cell ramps to a new value over 5 ms.
/// The design is made again only when a value it is made from moved. The key is filtered only
/// with [`with_key_filter`](Self::with_key_filter), whose ring the dsp figures for a key within full
/// scale. A
/// control input is never ramped: it is added to the control at every frame by the dsp runner,
/// which keeps the sum in its own domain, not in the range of the cell. A frame that is not finite
/// moves nothing.
///
/// # Latency, tail and idle
///
/// There is no latency. A key with nothing on it is at the level of silence, which the curve lifts
/// when its threshold is over -144 dB, its ratio over 1 and its range over 0 dB: the gain then
/// rests away from 0 dB, and the node reports idle once the signal, the key and every control input
/// are silent and the dsp processor says it is at rest (`Dynamics::is_at_rest`), keeping its state,
/// which is where the silence leaves it. For a curve that leaves silence alone the gain rests at 0
/// dB and the node reports idle once the signal, the key and every control input have been silent
/// for the dsp processor's tail to 120 dB down (`Dynamics::tail`: the slower of the attack and the
/// release), and clears the processor's state in that call. While the makeup is still ramping the
/// node does not report. A write to a cell wakes a skipped node (`Processor::wakes`), which moves
/// on by the frames skipped (`Dynamics::advance`) before it reads the cell, so from that call on it
/// plays as a node called all along does. It then asks again whether it is at rest, if a value it
/// applied moved.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{Key, UpwardCompressor};
/// use tutti_units::Db;
///
/// let (mut upward, controls) = UpwardCompressor::<f32>::new(ChannelMap::MONO, Key::Own);
/// controls.range.store(Db::new(18.0));
/// let (declaration, _processor) = prepare_alone(&mut upward, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 7);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct UpwardCompressor<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> UpwardCompressor<F> {
    /// An upward compressor over `map` keyed by `key`, at -40 dB, 2:1, 10 ms, 100 ms, no makeup and
    /// a range of 12 dB, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, UpwardControls) {
        let (cells, controls) = Cells::new(map, key, Db::new(-40.0));
        (
            Self {
                cells,
                float: PhantomData,
            },
            controls,
        )
    }

    /// This upward compressor with its detector reading the key through a filter of `kind`, and the cells
    /// that move the filter. The signal is not filtered. Two control inputs, the cutoff's and the
    /// quality's, are added after the range's.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for UpwardCompressor<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare::<F, UpwardCompressorCurve>(cx.config())
    }
}

/// A feed-forward upward expander over tutti-dsp-dynamics, of a width and a key chosen when it is
/// built, with a hard knee: the levels over the threshold are lifted away from it, by `ratio - 1`
/// dB for each dB they are over, and by no more than the range.
///
/// The ports, the controls, the latency, the tail and the idle rule are those of the
/// [`UpwardCompressor`], with the cells of [`UpwardControls`] and the curve of the upward expander.
/// The levels under the threshold pass unchanged, a key with nothing on it among them, so the curve
/// always leaves silence alone and the node reports idle once its tail has run out.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{Key, UpwardExpander};
/// use tutti_units::Db;
///
/// let (mut upward, controls) = UpwardExpander::<f32>::new(ChannelMap::STEREO, Key::SideChain);
/// controls.threshold.store(Db::new(-30.0));
/// let (declaration, _processor) = prepare_alone(&mut upward, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 8);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct UpwardExpander<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> UpwardExpander<F> {
    /// An upward expander over `map` keyed by `key`, at -20 dB, 2:1, 10 ms, 100 ms, no makeup and a
    /// range of 12 dB, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, UpwardControls) {
        let (cells, controls) = Cells::new(map, key, Db::new(-20.0));
        (
            Self {
                cells,
                float: PhantomData,
            },
            controls,
        )
    }

    /// This upward expander with its detector reading the key through a filter of `kind`, and the cells
    /// that move the filter. The signal is not filtered. Two control inputs, the cutoff's and the
    /// quality's, are added after the range's.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for UpwardExpander<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare::<F, UpwardExpanderCurve>(cx.config())
    }
}

struct UpwardProcessor<F: Float, C: Lift> {
    dynamics: Dynamics<F, C>,
    designed: DesignedValues<8>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    makeup: Control<Db>,
    range: Control<Db>,
    filter: Option<KeyFilterPorts>,
    out: AudioOutput,
}

impl<F: Float, C: Lift> Processor<F> for UpwardProcessor<F, C> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.dynamics.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.threshold.is_silent(&inputs)
                && self.ratio.is_silent(&inputs)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.makeup.is_silent(&inputs)
                && self.range.is_silent(&inputs)
                && self.filter.as_ref().is_none_or(|f| f.is_silent(&inputs));
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let [cutoff, quality] = self
                        .filter
                        .as_ref()
                        .map_or([0.0; 2], |f| f.values_at(&inputs, start));
                    let values = [
                        self.threshold.value(),
                        self.ratio.value_at(&inputs, start),
                        self.attack.value(),
                        self.release.value(),
                        self.makeup.value(),
                        self.range.value_at(&inputs, start),
                        cutoff,
                        quality,
                    ];
                    if self.designed.update(values) {
                        let controls = aim::<C>(values, self.filter.as_ref());
                        self.dynamics.retarget_clamped(&controls);
                        // A gain can rest elsewhere for the new values.
                        self.idle.end_report();
                    }
                    if at_once {
                        self.dynamics.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = DynamicsSignals {
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    makeup: self.makeup.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.dynamics.process(signals, key, block)
                });
            }
        }
        if quiet {
            // A gain that rests at 0 dB is cleared to it when the tail has run; one that rests
            // elsewhere is at rest when the runner says so.
            let tail = if self.dynamics.rest().get() == 0.0 {
                self.dynamics.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        // The clear takes a makeup ramp to its aim at once: it waits for the ramp.
        self.idle.set_ramping(self.dynamics.is_makeup_ramping());
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.dynamics,
            Dynamics::is_at_rest,
            Dynamics::reset,
        ) {
            io.report_idle();
        }
    }
}
