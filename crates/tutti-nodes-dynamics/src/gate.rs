//! The gate and the downward expander nodes.

use crate::key::{KeyFilterCells, KeyFilterPorts, key_filter};
use crate::{Key, KeyFilterControls, KeyFilterKind};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    GAIN_RAMP, Gate as Runner, GateControls as RunnerControls, GateSignals, MAX_RANGE,
    MAX_THRESHOLD,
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

/// The frames between two reads of the cells and the ratio's control input, at every frame that is a
/// multiple of it.
const GRID: usize = 16;

/// The cells an app writes to move a [`Gate`]; clones share the cells.
///
/// Each cell is kept inside its range: the threshold from the level of silence (`Db::FLOOR`,
/// -144 dB) up to the dsp's `MAX_THRESHOLD`, the times and the hold from zero up, the range from the
/// dsp's `MAX_RANGE` below zero up to 0 dB.
/// What a control input adds at a frame is bounded by the dsp's domain and not by the cell's range.
#[derive(Clone, Debug, Controls)]
pub struct GateControls {
    /// The key level at or above which the gate opens, in dB. A control input adds dB.
    pub threshold: Param<Db>,
    /// The time constant of the gate opening. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the gate closing. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// How long the gate stays open after the key falls under the threshold. A control input adds
    /// seconds.
    pub hold: Param<Seconds>,
    /// The gain of a closed gate, in dB, 0 or under. A control input adds dB.
    pub range: Param<Db>,
}

/// The cells an app writes to move an [`Expander`]; clones share the cells.
///
/// The ranges are the [`GateControls`]'s, and the ratio is kept from 1 up.
#[derive(Clone, Debug, Controls)]
pub struct ExpanderControls {
    /// The key level under which the expander turns the signal down, in dB. A control input adds
    /// dB.
    pub threshold: Param<Db>,
    /// The ratio, 1 (none) and up: the gain falls `ratio - 1` dB for each dB the key is under the
    /// threshold, down to the range. A control input moves it in octaves.
    pub ratio: Param<CompressionRatio>,
    /// The time constant of the expander opening. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the expander turning down. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// How long the expander stays open after the key falls under the threshold. A control input
    /// adds seconds.
    pub hold: Param<Seconds>,
    /// The lowest gain of the expander, in dB, 0 or under. A control input adds dB.
    pub range: Param<Db>,
}

/// The cells and the shape a gate and an expander share.
#[derive(Debug)]
struct Cells {
    map: ChannelMap,
    key: Key,
    threshold: Param<Db>,
    ratio: Option<Param<CompressionRatio>>,
    attack: Param<Seconds>,
    release: Param<Seconds>,
    hold: Param<Seconds>,
    range: Param<Db>,
    filter: Option<KeyFilterCells>,
}

impl Cells {
    fn prepare<F: Float>(
        &self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let key = (self.key == Key::SideChain).then(|| ports.audio_input(self.map));
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        let threshold = Control::declare(
            &mut ports,
            self.threshold.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let ratio = self.ratio.clone().map(|cell| {
            Control::declare(
                &mut ports,
                cell,
                Offset::Octaves,
                CompressionRatio::MIN..=CompressionRatio::MAX,
            )
        });
        let attack = Control::declare(
            &mut ports,
            self.attack.clone(),
            Offset::Octaves,
            seconds.clone(),
        );
        let release = Control::declare(
            &mut ports,
            self.release.clone(),
            Offset::Octaves,
            seconds.clone(),
        );
        let hold = Control::declare(&mut ports, self.hold.clone(), Offset::Linear, seconds);
        let range = Control::declare(
            &mut ports,
            self.range.clone(),
            Offset::Linear,
            -MAX_RANGE..=Db::UNITY,
        );
        let filter = self
            .filter
            .as_ref()
            .map(|f| f.declare::<F>(&mut ports, rate));
        let out = ports.audio_output(self.map);
        let [cutoff, quality] = filter.as_ref().map_or([0.0; 2], KeyFilterPorts::values);
        let designed = [
            threshold.value(),
            ratio.as_ref().map_or(0.0, Control::value),
            attack.value(),
            release.value(),
            hold.value(),
            range.value(),
            cutoff,
            quality,
        ];
        let mut gate = Runner::new(self.map.channels(), rate, GAIN_RAMP.to_samples_ceil(rate));
        gate.retarget_clamped(&aim(designed, ratio.is_some(), filter.as_ref()));
        gate.jump_to_target();
        ports.set_latency(gate.latency());
        let processor = GateProcessor {
            gate,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            key,
            threshold,
            ratio,
            attack,
            release,
            hold,
            range,
            filter,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// The dsp controls for the threshold, ratio (read only for an expander), attack, release, hold,
/// range and the key filter's cutoff and quality, in that order.
fn aim(values: [f64; 8], expands: bool, filter: Option<&KeyFilterPorts>) -> RunnerControls {
    let [
        threshold,
        ratio,
        attack,
        release,
        hold,
        range,
        cutoff,
        quality,
    ] = values;
    RunnerControls {
        threshold: Db::new(threshold),
        times: Ballistics::clamped(Seconds::new(attack), Seconds::new(release)),
        hold: Seconds::new(hold),
        range: Db::new(range),
        ratio: expands.then(|| CompressionRatio::clamped(ratio)),
        key_filter: key_filter(filter, [cutoff, quality]),
    }
}

/// A noise gate over tutti-dsp-dynamics, of a width and a key chosen when it is built: one open
/// or closed decision from the loudest key channel, applied as one gain to every channel.
///
/// The gate opens when the key is at or over the threshold (the attack time constant toward fully
/// open), stays open for the hold after the key falls under it, then closes toward the range (the
/// release time constant). Whatever the key does, the gain stays between the range and 0 dB.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1, only with [`Key::SideChain`]: the key, of the signal's map;
/// 3. a control input each, mono, for the threshold, the attack, the release, the hold and the
///    range, in that order, each an offset in the unit [`GateControls`] names, and after them, only
///    with [`with_key_filter`](Self::with_key_filter), one for the key filter's cutoff and one for
///    its quality ([`KeyFilterControls`]);
/// 4. audio output 0: the gated signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The threshold, the times, the hold and the range take their control inputs at every frame
/// (`GateSignals`), so an input at audio rate acts per frame; the hold of a frame is the one an
/// open frame starts. The cells, and the expander's ratio control input, are read at every frame
/// that is a multiple of 16 counted from frame 0 of the graph's outputs, and on the first frame of
/// a node added past frame 0, so the output does not depend on where the blocks were cut; the range
/// cell ramps to a new value over 5 ms. The design is made again only when a value it is made from
/// moved. The key is filtered only with [`with_key_filter`](Self::with_key_filter); the filter's
/// cutoff and quality are aimed with the other cells and take effect at once. The dsp's figure for
/// the filter's ring, which the tail counts, assumes a key within full scale (a peak of 1). A
/// control input is never ramped: it is added to the control at
/// every frame by the dsp runner, which keeps the sum in its own domain, not in the range of the
/// cell. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// There is no latency. A gate that is closed on silence reports idle once the signal, the key and
/// every control input have been silent for the dsp gate's tail to 120 dB down (`Gate::tail`: the
/// hold, then the release), and clears the gate's state in that call. A gate that rests open (a
/// threshold at the level of silence or under it opens the gate on silence) or part open (an
/// expander) reports idle once the dsp gate says it is at rest (`Gate::is_at_rest`), and keeps its
/// state, which is where the silence leaves it. While the range is still ramping the node does not
/// report: the dsp gate has nothing that moves a ramp over skipped frames. A write to a cell wakes
/// a skipped node (`Processor::wakes`), which asks the gate again whether it is at rest, so from
/// that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{Gate, Key};
/// use tutti_units::Db;
///
/// let (mut gate, controls) = Gate::<f32>::new(ChannelMap::MONO, Key::Own);
/// controls.range.store(Db::new(-60.0));
/// let (declaration, _processor) = prepare_alone(&mut gate, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Gate<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Gate<F> {
    /// A gate over `map` keyed by `key`, at -40 dB, an attack of 1 ms, a release of 100 ms, a hold
    /// of 10 ms and a range of -80 dB, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, GateControls) {
        let controls = GateControls {
            threshold: Param::new(Db::new(-40.0)),
            attack: Param::new(Seconds::new(0.001)),
            release: Param::new(Seconds::new(0.1)),
            hold: Param::new(Seconds::new(0.01)),
            range: Param::new(Db::new(-80.0)),
        };
        let node = Self {
            cells: Cells {
                map,
                key,
                threshold: controls.threshold.clone(),
                ratio: None,
                attack: controls.attack.clone(),
                release: controls.release.clone(),
                hold: controls.hold.clone(),
                range: controls.range.clone(),
                filter: None,
            },
            float: PhantomData,
        };
        (node, controls)
    }

    /// This gate with its detector reading the key through a filter of `kind`, and the cells
    /// that move the filter. The signal is not filtered. Two control inputs, the cutoff's and the
    /// quality's, are added after the range's.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for Gate<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare(cx.config())
    }
}

/// A downward expander over tutti-dsp-dynamics: a [`Gate`] whose closed gain follows a ratio, so
/// that the signal under the threshold is turned down by `ratio - 1` dB for each dB it is under,
/// down to the range.
///
/// The ports, the controls, the latency, the tail and the idle rule are the [`Gate`]'s, with a
/// ratio control input after the threshold's:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1, only with [`Key::SideChain`]: the key, of the signal's map;
/// 3. a control input each, mono, for the threshold, the ratio, the attack, the release, the hold
///    and the range, in that order, each an offset in the unit [`ExpanderControls`] names;
/// 4. audio output 0: the expanded signal, of the signal's map.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{Expander, Key};
/// use tutti_units::CompressionRatio;
///
/// let (mut expander, controls) = Expander::<f32>::new(ChannelMap::STEREO, Key::Own);
/// controls.ratio.store(CompressionRatio::new(3.0).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut expander, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 7);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Expander<F> {
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Expander<F> {
    /// An expander over `map` keyed by `key`, at -40 dB, 2:1, an attack of 1 ms, a release of
    /// 100 ms, a hold of 10 ms and a range of -80 dB, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, key: Key) -> (Self, ExpanderControls) {
        let controls = ExpanderControls {
            threshold: Param::new(Db::new(-40.0)),
            ratio: Param::new(CompressionRatio::clamped(2.0)),
            attack: Param::new(Seconds::new(0.001)),
            release: Param::new(Seconds::new(0.1)),
            hold: Param::new(Seconds::new(0.01)),
            range: Param::new(Db::new(-80.0)),
        };
        let node = Self {
            cells: Cells {
                map,
                key,
                threshold: controls.threshold.clone(),
                ratio: Some(controls.ratio.clone()),
                attack: controls.attack.clone(),
                release: controls.release.clone(),
                hold: controls.hold.clone(),
                range: controls.range.clone(),
                filter: None,
            },
            float: PhantomData,
        };
        (node, controls)
    }

    /// This expander with its detector reading the key through a filter of `kind`, and the cells
    /// that move the filter. The signal is not filtered. Two control inputs, the cutoff's and the
    /// quality's, are added after the range's.
    #[must_use]
    pub fn with_key_filter(mut self, kind: KeyFilterKind) -> (Self, KeyFilterControls) {
        let (filter, controls) = KeyFilterCells::new(kind);
        self.cells.filter = Some(filter);
        (self, controls)
    }
}

impl<F: Float> Node<F> for Expander<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.cells.prepare(cx.config())
    }
}

struct GateProcessor<F: Float> {
    gate: Runner<F>,
    designed: DesignedValues<8>,
    idle: Idle,
    signal: AudioInput,
    key: Option<AudioInput>,
    threshold: Control<Db>,
    ratio: Option<Control<CompressionRatio>>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    hold: Control<Seconds>,
    range: Control<Db>,
    filter: Option<KeyFilterPorts>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for GateProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        // A gate has nothing to move over skipped frames: it does not report with a ramp going.
        let _ = self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.key.is_none_or(|port| inputs.is_silent(port))
                && self.threshold.is_silent(&inputs)
                && self.ratio.as_ref().is_none_or(|c| c.is_silent(&inputs))
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs)
                && self.hold.is_silent(&inputs)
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
                        self.ratio
                            .as_ref()
                            .map_or(0.0, |c| c.value_at(&inputs, start)),
                        self.attack.value(),
                        self.release.value(),
                        self.hold.value(),
                        self.range.value(),
                        cutoff,
                        quality,
                    ];
                    if self.designed.update(values) {
                        self.gate.retarget_clamped(&aim(
                            values,
                            self.ratio.is_some(),
                            self.filter.as_ref(),
                        ));
                        // A gate can rest elsewhere for the new values, over a ramp.
                        self.idle.end_report();
                    }
                    if at_once {
                        self.gate.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = GateSignals {
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    attack: self.attack.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                    hold: self.hold.modulation(&inputs, range.clone()),
                    range: self.range.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range.clone(), |block| {
                    let key = match self.key {
                        Some(port) => inputs.get(port).slice(range),
                        None => block.input(),
                    };
                    self.gate.process(signals, key, block)
                });
            }
        }
        if quiet {
            // A gate that closes on silence is cleared to closed when the tail has run; one that
            // opens on silence (or, as an expander, rests part open) is at rest when the runner
            // says so.
            let tail = if self.gate.rest() == 0.0 {
                self.gate.tail(Idle::FLOOR)
            } else {
                Tail::Unknown
            };
            self.idle.set_tail(tail);
        }
        self.idle.set_ramping(self.gate.is_range_ramping());
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.gate,
            Runner::is_at_rest,
            Runner::reset,
        ) {
            io.report_idle();
        }
    }
}
