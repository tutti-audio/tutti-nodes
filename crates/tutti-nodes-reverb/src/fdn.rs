//! The feedback delay network node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_reverb::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_reverb::{FdnControls as Aim, FdnLayout, FdnReverb as Dsp, MAX_LINES, MaxDecay};
use tutti_graph_controls::{Choice, Control, DesignedValues, LinearLaw, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Latency, Mix, SampleRate, Samples, Seconds, StereoWidth, Tail};

/// The most delay lines a network can have, 16.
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
    pub(crate) frozen: Choice<bool>,
}

impl Network {
    /// Adds the control inputs of the three decays, the size, the diffusion, the depth and the
    /// rate to `ports`, in that order.
    pub(crate) fn declare(ports: &mut Ports, cells: &NetworkCells, max_decay: MaxDecay) -> Self {
        let decay_range = MaxDecay::MIN..=max_decay.get();
        let decays = cells
            .decays
            .clone()
            .map(|cell| Control::declare(ports, cell, LinearLaw, decay_range.clone()));
        let mut unit = |cell: &Param<Mix>| {
            Control::declare(ports, cell.clone(), LinearLaw, Mix::DRY..=Mix::WET)
        };
        let (size, diffusion, depth) = (
            unit(&cells.size),
            unit(&cells.diffusion),
            unit(&cells.depth),
        );
        let rate = Control::declare(ports, cells.rate.clone(), OctaveLaw, RATE_MIN..=RATE_MAX);
        Self {
            decays,
            size,
            diffusion,
            depth,
            rate,
            frozen: ports.choice(cells.frozen.clone()),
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

/// The knobs of an [`Fdn`].
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it to its range when it
/// reads it.
///
/// The three decay times are how long the sound takes to fall by 60 dB, for low, middle and high
/// frequencies. A higher band is never longer than the one below it.
#[derive(Clone, Debug, Controls)]
pub struct FdnControls {
    /// The decay time of the low frequencies, from 50 ms to the node's `max_decay`.
    ///
    /// A control input adds seconds.
    pub low: Param<Seconds>,
    /// The decay time of the middle frequencies, from 50 ms to `max_decay`.
    ///
    /// A value above [`low`](Self::low) is read as `low`. A control input adds seconds.
    pub mid: Param<Seconds>,
    /// The decay time of the high frequencies, from 50 ms to `max_decay`.
    ///
    /// A value above [`mid`](Self::mid) is read as `mid`. A control input adds seconds.
    pub high: Param<Seconds>,
    /// The size of the room, 0 to 1. At one half the delay lines have their own lengths.
    ///
    /// It moves them from half to one and a half times that. A change takes seconds to arrive, so
    /// that no change of pitch is heard. A control input adds to it.
    pub size: Param<Mix>,
    /// How much the delay lines feed each other: 0 gives separate echoes, 1 a dense wash.
    ///
    /// A control input adds to it.
    pub diffusion: Param<Mix>,
    /// How much the lengths of the delay lines wobble, which smooths the sound. 0 is off.
    ///
    /// At 1 they move 8 frames either way at 44.1 kHz. A control input adds to it.
    pub depth: Param<Mix>,
    /// How many times a second the lengths wobble, 0.05 to 5 Hz.
    ///
    /// A control input moves it in octaves.
    pub rate: Param<Hz>,
    /// Freezes the reverb: what is in it goes round forever, and new input is muted.
    ///
    /// The change takes 20 ms. Other settings written meanwhile apply when it thaws. It has no
    /// control input.
    pub frozen: Param<bool>,
    /// The gap before the reverb, 0 to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY).
    ///
    /// A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the stereo image: 0 is mono, 1 the reverb's own.
    ///
    /// It goes up to [`WIDTH_MAX`](crate::WIDTH_MAX). A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the output in decibels.
    ///
    /// It goes from [`WET_MIN`](crate::WET_MIN) to [`WET_MAX`](crate::WET_MAX). A control input
    /// adds decibels.
    pub wet: Param<Db>,
}

/// A hall you set in seconds: how long the sound takes to die, for low, middle and high
/// frequencies.
///
/// It is a *feedback delay network*: several delay lines that feed each other. More lines give a
/// denser sound and cost more. For a quick warm room use [`Freeverb`](crate::Freeverb).
///
/// The lengths of the lines are near prime numbers (`FdnLayout::tuned`), and each line is filtered
/// so that all of them die away together.
///
/// The mean of the input's channels feeds every line, and the lines alternate between the left and
/// right outputs. The output is the echoes alone.
///
/// # Examples
///
/// Eight lines, a short middle band, and one click in:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::MaxDecay;
/// use tutti_nodes_reverb::Fdn;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut hall, knobs) = Fdn::<f32>::new(ChannelMap::MONO, 8, MaxDecay::DEFAULT);
/// knobs.mid.store(Seconds::new(1.5));
/// knobs.pre_delay.store(Seconds::new(0.02)); // 960 frames
///
/// let mut rig = NodeRig::prepare(&mut hall, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<11>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut heard = Vec::new();
/// for block in 0..16 {
///     let mut input = rig.audio_input_mut(signal);
///     input.plane_mut(0).fill(0.0);
///     if block == 0 {
///         input.plane_mut(0)[0] = 1.0; // the click
///     }
///     # let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     heard.extend_from_slice(rig.audio_output(out).plane(0));
/// }
/// assert!(heard[..960].iter().all(|&y| y == 0.0));
/// assert!(heard[960..].iter().any(|&y| y != 0.0));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio inputs 1 to 3 | the low, mid and high decay control inputs, mono: seconds |
/// | audio inputs 4 to 6 | the size, diffusion and depth control inputs, mono |
/// | audio input 7 | the rate control input, mono: octaves |
/// | audio input 8 | the pre-delay control input, mono: seconds |
/// | audio input 9 | the width control input, mono |
/// | audio input 10 | the wet control input, mono: decibels |
/// | audio output 0 | the echoes, stereo |
///
/// # Starting settings
///
/// The decay times start at 2.4, 2 and 1.2 seconds. The size is one half, the diffusion 1 and the
/// wobble off, at a rate of 0.5 Hz. There is no pre-delay, the width is 1 and the wet level 0 dB.
///
/// A decay time never goes past `max_decay`, and the node has no endless decay: use
/// [`frozen`](FdnControls::frozen) for that.
///
/// # Latency, tail and idle
///
/// The node has no latency. Its tail follows the decay times and the pre-delay. Where the wobble or
/// a moving size makes it impossible to say, the node rests only once it is exactly silent inside.
/// See [Resting and skipping](crate#resting-and-skipping).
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
    /// Creates a network of `lines` delay lines for a signal with the channels of `map`, and its
    /// knobs.
    ///
    /// `lines` is kept from 1 to [`MAX_FDN_LINES`]. `max_decay` is the longest decay time the knobs
    /// can ask for.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_reverb::MaxDecay;
    /// use tutti_nodes_reverb::Fdn;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, knobs) = Fdn::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT);
    /// assert_eq!(knobs.low.load(), Seconds::new(2.4));
    /// assert_eq!(knobs.mid.load(), Seconds::new(2.0));
    /// ```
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
        )?;
        let layout = layout(config.sample_rate(), self.lines, self.max_decay);
        let mut reverb = Dsp::new(&layout, config.sample_rate()).map_err(PrepareError::failed)?;
        let designed = network.values::<F>(None);
        reverb.retarget_clamped(&aim(designed));
        reverb.set_frozen(network.frozen.value());
        reverb.jump_to_target();
        let engine = FdnEngine {
            reverb,
            designed: DesignedValues::new(designed),
            size: SizeMove::new(designed[3]),
            network,
        };
        Ok(ports.finish(Reverb::new(engine, stage, Latency::ZERO, signal)))
    }
}

/// Whether the size a network is asked for was moved since it last took one at once. The dsp does
/// not say whether its lines are still on their way to a new size, and they can be for seconds.
pub(crate) struct SizeMove {
    asked: f64,
    has_moved: bool,
}

impl SizeMove {
    /// A network that stands at `size`.
    pub(crate) const fn new(size: f64) -> Self {
        Self {
            asked: size,
            has_moved: false,
        }
    }

    /// Takes note that the network is asked for `size`.
    pub(crate) fn aim(&mut self, size: f64) {
        self.has_moved |= size != self.asked;
        self.asked = size;
    }

    /// Takes note that the network took the size it was asked for at once.
    pub(crate) fn jump(&mut self) {
        self.has_moved = false;
    }

    /// Whether the lines may still be moving.
    pub(crate) const fn has_moved(&self) -> bool {
        self.has_moved
    }
}

struct FdnEngine<F: Float> {
    reverb: Dsp<F>,
    designed: DesignedValues<8>,
    network: Network,
    size: SizeMove,
}

impl<F: Float> Engine<F> for FdnEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = self.network.values(reading);
        self.size.aim(values[3]);
        if self.designed.update(values) {
            self.reverb.retarget_clamped(&aim(values));
            self.reverb.set_frozen(self.network.frozen.value());
        }
    }

    fn jump(&mut self) {
        self.reverb.jump_to_target();
        self.size.jump();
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

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.reverb) || self.size.has_moved()
    }

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
