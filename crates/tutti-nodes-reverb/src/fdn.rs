//! The feedback delay network node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_reverb::{FdnControls as Aim, FdnLayout, FdnReverb as Dsp, MAX_LINES, MaxDecay};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Mix, SampleRate, Samples, Seconds, StereoWidth, Tail};

/// The most lines a network of the node has: the dsp's table of line lengths holds sixteen.
pub const MAX_FDN_LINES: usize = 16;

/// The slowest rate of the modulation, 0.05 Hz.
const RATE_MIN: Hz = Hz::new(0.05);

/// The fastest rate of the modulation, 5 Hz.
const RATE_MAX: Hz = Hz::new(5.0);

/// `lines` kept from 1 to the most a network of a node has.
pub(crate) fn line_count(lines: usize) -> usize {
    lines.clamp(1, MAX_FDN_LINES.min(MAX_LINES))
}

/// The stereo layout of `lines` lines tuned for `rate`, whose decays stop at `max_decay`.
pub(crate) fn layout(rate: SampleRate, lines: usize, max_decay: MaxDecay) -> FdnLayout {
    FdnLayout::tuned(rate, lines)
        .with_width(ChannelCount::STEREO)
        .with_max_decay(max_decay)
}

/// The cells of a network's own controls; clones share the cells.
#[derive(Clone, Debug)]
pub(crate) struct NetworkCells {
    /// The low, mid and high decay.
    pub(crate) decays: [Param<Seconds>; 3],
    pub(crate) size: Param<Mix>,
    pub(crate) diffusion: Param<Mix>,
    pub(crate) depth: Param<Mix>,
    pub(crate) rate: Param<Hz>,
    pub(crate) frozen: Param<bool>,
}

impl NetworkCells {
    /// The dsp's default controls, thawed; a decay the dsp states as endless is `max_decay`.
    pub(crate) fn new(max_decay: MaxDecay) -> Self {
        let start = Aim::DEFAULT;
        let seconds = |decay: Option<Seconds>| Param::new(decay.unwrap_or(max_decay.get()));
        Self {
            decays: [seconds(start.low), seconds(start.mid), seconds(start.high)],
            size: Param::new(start.size),
            diffusion: Param::new(start.diffusion),
            depth: Param::new(start.depth),
            rate: Param::new(start.rate),
            frozen: Param::new(false),
        }
    }
}

/// The controls of a network in a node being prepared.
pub(crate) struct Network {
    decays: [Control<Seconds>; 3],
    size: Control<Mix>,
    diffusion: Control<Mix>,
    depth: Control<Mix>,
    rate: Control<Hz>,
    pub(crate) frozen: Setting<bool>,
}

impl Network {
    /// Adds the control inputs of the three decays, the size, the diffusion, the depth and the
    /// rate to `ports`, in that order.
    pub(crate) fn declare(ports: &mut Ports, cells: &NetworkCells, max_decay: MaxDecay) -> Self {
        let decay_range = MaxDecay::MIN..=max_decay.get();
        let decays = cells
            .decays
            .clone()
            .map(|cell| Control::declare(ports, cell, Offset::Linear, decay_range.clone()));
        let mut unit = |cell: &Param<Mix>| {
            Control::declare(ports, cell.clone(), Offset::Linear, Mix::DRY..=Mix::WET)
        };
        let (size, diffusion, depth) = (
            unit(&cells.size),
            unit(&cells.diffusion),
            unit(&cells.depth),
        );
        let rate = Control::declare(
            ports,
            cells.rate.clone(),
            Offset::Octaves,
            RATE_MIN..=RATE_MAX,
        );
        Self {
            decays,
            size,
            diffusion,
            depth,
            rate,
            frozen: ports.setting(cells.frozen.clone()),
        }
    }

    /// The controls where `reading` says, in the order of [`aim`], and the step of the freeze.
    pub(crate) fn values<F: Float>(&self, reading: Reading<'_, '_, '_, F>) -> [f64; 8] {
        [
            read(&self.decays[0], reading),
            read(&self.decays[1], reading),
            read(&self.decays[2], reading),
            read(&self.size, reading),
            read(&self.diffusion, reading),
            read(&self.depth, reading),
            read(&self.rate, reading),
            self.frozen.step(),
        ]
    }

    /// Whether every control input of the network is silent in this block.
    pub(crate) fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.decays.iter().all(|d| d.is_silent(inputs))
            && self.size.is_silent(inputs)
            && self.diffusion.is_silent(inputs)
            && self.depth.is_silent(inputs)
            && self.rate.is_silent(inputs)
    }
}

/// The cells an app writes to move an [`Fdn`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct FdnControls {
    /// The time to fall 60 dB at DC and in the low band, from [`MaxDecay::MIN`] (50 ms) to the
    /// `max_decay` the node was built with. A control input adds seconds.
    pub low: Param<Seconds>,
    /// The time in the mid band, from 50 ms to `max_decay`, and no longer than `low`: a mid above
    /// the low is read as the low. A control input adds seconds.
    pub mid: Param<Seconds>,
    /// The time at Nyquist and in the high band, from 50 ms to `max_decay`, and no longer than
    /// `mid`: a high above the mid is read as the mid. A control input adds seconds.
    pub high: Param<Seconds>,
    /// The size, `0` to `1`: every line is from half to one and a half times its length at `1/2`.
    /// A move lands over seconds, by design: a line's length moves half a frame in 32, so that no
    /// pitch artefact is heard. A control input adds to it.
    pub size: Param<Mix>,
    /// How much the lines mix, `0` (parallel combs) to `1` (a Householder matrix). A control input
    /// adds to it.
    pub diffusion: Param<Mix>,
    /// The depth of the modulation of the lines' lengths: at `1` they move 8 frames at 44.1 kHz
    /// (scaled to the rate) either way, at `0` not at all. A control input adds to it.
    pub depth: Param<Mix>,
    /// The rate of the modulation, 0.05 Hz to 5 Hz. A control input moves it in octaves.
    pub rate: Param<Hz>,
    /// Whether the reverb is frozen: the loop at gain one and the input muted, so what is in the
    /// reverb goes round for ever. The change ramps over 20 ms; the controls written while frozen
    /// apply when it thaws. A frozen reverb never reports idle. No control input moves it.
    pub frozen: Param<bool>,
    /// The pre-delay, `0` to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY). A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the stereo image, `0` (mono) to [`WIDTH_MAX`](crate::WIDTH_MAX); `1` leaves the
    /// network's own. A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the output in decibels, [`WET_MIN`](crate::WET_MIN) to
    /// [`WET_MAX`](crate::WET_MAX). A control input adds decibels.
    pub wet: Param<Db>,
}

/// A feedback delay network as a node: the signal, of any width, through a pre-delay and a network
/// of delay lines mixed by a Householder matrix, with a decay time in three bands, into a stereo wet
/// output.
///
/// The reverb is `tutti-dsp-reverb`'s `FdnReverb` over its table of line lengths near primes
/// (`FdnLayout::tuned`, up to [`MAX_FDN_LINES`] lines): the mean of the input's channels feeds every
/// line, and line `i` of `N` feeds output channel `i mod 2`. Every line's loop filter is designed
/// for its length, so the lines fall alike and the network falls 60 dB in the time asked for in each
/// band. The output is the wet signal alone: the blend with the dry input is the graph's mix.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio inputs 1 to 3: the low, mid and high decay control inputs, mono, offsets in seconds;
/// 3. audio inputs 4 to 6: the size, diffusion and depth control inputs, mono, offsets added to
///    each;
/// 4. audio input 7: the rate control input, mono, an offset in octaves;
/// 5. audio input 8: the pre-delay control input, mono, an offset in seconds;
/// 6. audio input 9: the width control input, mono, an offset added to the width;
/// 7. audio input 10: the wet control input, mono, an offset in decibels;
/// 8. audio output 0: the stereo wet signal.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The decays start at 2.4 s, 2 s and 1.2 s, the size at one half, the diffusion at 1, the
/// modulation off (a depth of 0, a rate of 0.5 Hz), the pre-delay at none, the width at 1 and the
/// level at 0 dB. The reverb reads the decays, the size, the diffusion, the depth and the rate every
/// 16 frames (counted from frame 0 of the graph's outputs, so the output does not depend on where
/// the blocks were cut) and moves them on ramps of its own over 20 ms; the pre-delay moves at no
/// more than the dsp delay's `DELAY_SLEW`. The network never decays for a decay of `None`, which the
/// node does not offer: the decays stop at `max_decay`. The freeze mode is the `frozen` setting.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and every control input silent the node reports idle when the
/// network's tail has run, clearing the network and the pre-delay in that call, or when every line
/// and shelf and the pre-delay are exactly at rest (`FdnReverb::is_at_rest`), clearing nothing,
/// whichever comes first. The tail is the dsp's `FdnReverb::tail` to the idle floor of 120 dB, and
/// the longest the pre-delay can be at present, and follows the controls; where the dsp proves none
/// (`Tail::Unknown`, a modulation that costs more per trip than the decay takes away, or a line
/// that moves) only the exact rest reports. A frozen network that keeps sound is never at rest and
/// never reports.
///
/// A write to a cell wakes a skipped node. The modulation's phase runs with the chunks of 32 frames
/// since the network was last cleared. The first call after a skip moves the network
/// (`FdnReverb::advance`), the pre-delay, the width and the level on by the frames skipped, on the
/// controls they had, before it reads a cell, so the network that was skipped and the network that
/// rendered the silence are at the same phase and the same point of every ramp, with every line
/// empty, and give the same bits. A node first called past frame 0 of the graph's outputs takes the
/// frames before it as skipped, and takes its controls at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::MaxDecay;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_reverb::Fdn;
/// use tutti_units::Seconds;
///
/// let (mut reverb, controls) = Fdn::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT);
/// controls.mid.store(Seconds::new(1.5));
/// let (declaration, _processor) = prepare_alone(&mut reverb, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 11);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Fdn<F> {
    map: ChannelMap,
    lines: usize,
    max_decay: MaxDecay,
    cells: Cells,
    network: NetworkCells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fdn<F> {
    /// A network of `lines` lines (from 1 to [`MAX_FDN_LINES`], clamped to them) over a signal of
    /// `map`, whose decays stop at `max_decay`, and the cells that move it.
    #[must_use]
    pub fn new(map: ChannelMap, lines: usize, max_decay: MaxDecay) -> (Self, FdnControls) {
        let cells = Cells::new(true);
        let network = NetworkCells::new(max_decay);
        let [low, mid, high] = network.decays.clone();
        let controls = FdnControls {
            low,
            mid,
            high,
            size: network.size.clone(),
            diffusion: network.diffusion.clone(),
            depth: network.depth.clone(),
            rate: network.rate.clone(),
            frozen: network.frozen.clone(),
            pre_delay: cells.pre_delay.clone(),
            width: cells.width.clone(),
            wet: cells.wet.clone(),
        };
        let node = Self {
            map,
            lines: line_count(lines),
            max_decay,
            network,
            cells,
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the low, mid and high decay in seconds, the size, the diffusion, the depth
/// and the rate, in that order (the last value, the freeze, is not among the dsp's controls). The
/// dsp puts a band that is longer than the one below it at that band's time.
pub(crate) fn aim(values: [f64; 8]) -> Aim {
    Aim {
        low: Some(Seconds::new(values[0])),
        mid: Some(Seconds::new(values[1])),
        high: Some(Seconds::new(values[2])),
        size: Mix::clamped(values[3]),
        diffusion: Mix::clamped(values[4]),
        depth: Mix::clamped(values[5]),
        rate: Hz::new(values[6]),
    }
}

impl<F: Float> Node<F> for Fdn<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let network = Network::declare(&mut ports, &self.network, self.max_decay);
        let stage = Stage::declare(
            &mut ports,
            &self.cells,
            self.map,
            ChannelMap::STEREO,
            config,
        );
        let layout = layout(config.sample_rate(), self.lines, self.max_decay);
        let mut reverb = Dsp::new(&layout, config.sample_rate()).map_err(PrepareError::failed)?;
        let designed = network.values::<F>(None);
        reverb.retarget_clamped(&aim(designed));
        reverb.set_frozen(network.frozen.value());
        reverb.jump_to_target();
        let engine = FdnEngine {
            reverb,
            designed: DesignedValues::new(designed),
            network,
        };
        Ok(ports.finish(Reverb::new(engine, stage, signal)))
    }
}

struct FdnEngine<F: Float> {
    reverb: Dsp<F>,
    designed: DesignedValues<8>,
    network: Network,
}

impl<F: Float> Engine<F> for FdnEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = self.network.values(reading);
        if self.designed.update(values) {
            self.reverb.retarget_clamped(&aim(values));
            self.reverb.set_frozen(self.network.frozen.value());
        }
    }

    fn jump(&mut self) {
        self.reverb.jump_to_target();
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.network.is_silent(inputs)
    }

    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.reverb.process(block)
    }

    fn tail(&self) -> Tail {
        self.reverb.tail(Idle::FLOOR)
    }

    fn is_at_rest(&self) -> bool {
        self.reverb.is_at_rest()
    }

    fn advance(&mut self, frames: Samples) {
        self.reverb.advance(frames);
    }

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
