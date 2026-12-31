//! The plate node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_reverb::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_reverb::{MaxDecay, PlateControls as Aim, PlateLayout, PlateReverb as Dsp};
use tutti_graph_controls::{Choice, Control, DesignedValues, LinearLaw, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Latency, Mix, Samples, Seconds, StereoWidth, Tail};

/// The lowest bandwidth, 10 Hz.
const BANDWIDTH_MIN: Hz = Hz::new(10.0);

/// The slowest rate of the modulation, 0.05 Hz.
const RATE_MIN: Hz = Hz::new(0.05);

/// The fastest rate of the modulation, 5 Hz.
const RATE_MAX: Hz = Hz::new(5.0);

/// The knobs of a [`Plate`].
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it to its range when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct PlateControls {
    /// How long the sound takes to fall by 60 dB, from 50 ms to the node's `max_decay`.
    ///
    /// It is the time of the loop of the plate's eight delays. The slowest frequency can take up to
    /// 1.75 times as long. A control input adds seconds.
    pub decay: Param<Seconds>,
    /// The damping, 0 to 1: how fast the high frequencies die away. A control input adds to it.
    ///
    /// The pole of the low-pass in each half of the loop is `damping * 0.999`.
    pub damping: Param<Mix>,
    /// The highest frequency let into the plate, from 10 Hz to 0.9 of half the sample rate.
    ///
    /// It is the cutoff of a gentle low-pass filter. A control input moves it in octaves.
    pub bandwidth: Param<Hz>,
    /// How smeared the echoes are: 0 gives distinct echoes, 1 the paper's full smoothness.
    ///
    /// A control input adds to it.
    pub diffusion: Param<Mix>,
    /// How much two of the plate's delays wobble, 0 to 1. A control input adds to it.
    ///
    /// At 1 they move 16 frames either way at 29761 Hz.
    pub depth: Param<Mix>,
    /// How many times a second they wobble, 0.05 to 5 Hz. A control input moves it in octaves.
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
    /// The width of the stereo image: 0 is mono, 1 the plate's own.
    ///
    /// It goes up to [`WIDTH_MAX`](crate::WIDTH_MAX). A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the output in decibels.
    ///
    /// It goes from [`WET_MIN`](crate::WET_MIN) to [`WET_MAX`](crate::WET_MAX). A control input
    /// adds decibels.
    pub wet: Param<Db>,
}

/// A plate reverb: the bright, dense sound of a studio's ringing sheet of metal.
///
/// The mean of the input's channels goes into a stereo output, which holds the echoes alone.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::MaxDecay;
/// use tutti_nodes_reverb::Plate;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut plate, knobs) = Plate::<f32>::new(ChannelMap::MONO, MaxDecay::DEFAULT);
/// knobs.pre_delay.store(Seconds::new(0.02)); // 960 frames
///
/// let mut rig = NodeRig::prepare(&mut plate, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<10>()?;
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
/// | audio input 1 | the decay control input, mono: seconds |
/// | audio input 2 | the damping control input, mono |
/// | audio input 3 | the bandwidth control input, mono: octaves |
/// | audio inputs 4 and 5 | the diffusion and depth control inputs, mono |
/// | audio input 6 | the rate control input, mono: octaves |
/// | audio input 7 | the pre-delay control input, mono: seconds |
/// | audio input 8 | the width control input, mono |
/// | audio input 9 | the wet control input, mono: decibels |
/// | audio output 0 | the echoes, stereo |
///
/// # Starting settings
///
/// They follow the table of the paper below: a decay of 1.8 s, a damping of 0.0005, a bandwidth of
/// 20 kHz, full diffusion and no wobble (rate 1 Hz). There is no pre-delay, the width is 1 and the
/// wet level 0 dB.
///
/// # Algorithm
///
/// The plate is Jon Dattorro's ("Effect Design, Part 1", *JAES* 45(9), 1997): a bandwidth filter,
/// four diffusers and a loop of two halves in a figure of eight. Seven taps inside the loop feed
/// each output.
///
/// # Latency, tail and idle
///
/// The node has no latency. Its tail follows the decay, the damping and the pre-delay. Where the
/// wobble makes it impossible to say, the node rests only once it is exactly silent inside. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Plate<F> {
    map: ChannelMap,
    max_decay: MaxDecay,
    cells: Cells,
    decay: Param<Seconds>,
    damping: Param<Mix>,
    bandwidth: Param<Hz>,
    diffusion: Param<Mix>,
    depth: Param<Mix>,
    rate: Param<Hz>,
    frozen: Param<bool>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Plate<F> {
    /// Creates a plate for a signal with the channels of `map`, and its knobs.
    ///
    /// `max_decay` is the longest decay time the knob can ask for.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_reverb::MaxDecay;
    /// use tutti_nodes_reverb::Plate;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, knobs) = Plate::<f32>::new(ChannelMap::MONO, MaxDecay::DEFAULT);
    /// assert_eq!(knobs.decay.load(), Seconds::new(1.8));
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, max_decay: MaxDecay) -> (Self, PlateControls) {
        let cells = Cells::new(true);
        let start = Aim::DEFAULT;
        let controls = PlateControls {
            decay: Param::new(start.decay.unwrap_or(max_decay.get())),
            damping: Param::new(start.damping),
            bandwidth: Param::new(start.bandwidth),
            diffusion: Param::new(start.diffusion),
            depth: Param::new(start.depth),
            rate: Param::new(start.rate),
            frozen: Param::new(false),
            pre_delay: cells.pre_delay.clone(),
            width: cells.width.clone(),
            wet: cells.wet.clone(),
        };
        let node = Self {
            map,
            max_decay,
            decay: controls.decay.clone(),
            damping: controls.damping.clone(),
            bandwidth: controls.bandwidth.clone(),
            diffusion: controls.diffusion.clone(),
            depth: controls.depth.clone(),
            rate: controls.rate.clone(),
            frozen: controls.frozen.clone(),
            cells,
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the decay in seconds, the damping, the bandwidth in hertz, the diffusion,
/// the depth and the rate, in that order.
fn aim(values: [f64; 6]) -> Aim {
    Aim {
        decay: Some(Seconds::new(values[0])),
        damping: Mix::clamped(values[1]),
        bandwidth: Hz::new(values[2]),
        diffusion: Mix::clamped(values[3]),
        depth: Mix::clamped(values[4]),
        rate: Hz::new(values[5]),
    }
}

impl<F: Float> Node<F> for Plate<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        // The dsp plate has no input filter where the highest bandwidth is under the lowest.
        let top = Hz::new(0.45 * config.sample_rate().get());
        if top.get() < BANDWIDTH_MIN.get() {
            return Err(PrepareError::failed(
                "the sample rate is too low for a plate's bandwidth",
            ));
        }
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let decay = Control::declare(
            &mut ports,
            self.decay.clone(),
            LinearLaw,
            MaxDecay::MIN..=self.max_decay.get(),
        );
        let damping = Control::declare(
            &mut ports,
            self.damping.clone(),
            LinearLaw,
            Mix::DRY..=Mix::WET,
        );
        let bandwidth = Control::declare(
            &mut ports,
            self.bandwidth.clone(),
            OctaveLaw,
            BANDWIDTH_MIN..=top,
        );
        let diffusion = Control::declare(
            &mut ports,
            self.diffusion.clone(),
            LinearLaw,
            Mix::DRY..=Mix::WET,
        );
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            LinearLaw,
            Mix::DRY..=Mix::WET,
        );
        let rate = Control::declare(
            &mut ports,
            self.rate.clone(),
            OctaveLaw,
            RATE_MIN..=RATE_MAX,
        );
        let stage = Stage::declare(
            &mut ports,
            &self.cells,
            self.map,
            ChannelMap::STEREO,
            config,
        )?;
        let mut reverb = Dsp::new(&PlateLayout::new(self.max_decay), config.sample_rate());
        let frozen = ports.choice(self.frozen.clone());
        let designed = [
            decay.value(),
            damping.value(),
            bandwidth.value(),
            diffusion.value(),
            depth.value(),
            rate.value(),
            frozen.step(),
        ];
        reverb.retarget_clamped(&aim(core::array::from_fn(|n| designed[n])));
        reverb.set_frozen(frozen.value());
        reverb.jump_to_target();
        let engine = PlateEngine {
            reverb,
            designed: DesignedValues::new(designed),
            decay,
            damping,
            bandwidth,
            diffusion,
            depth,
            rate,
            frozen,
        };
        Ok(ports.finish(Reverb::new(engine, stage, Latency::ZERO, signal)))
    }
}

struct PlateEngine<F: Float> {
    reverb: Dsp<F>,
    designed: DesignedValues<7>,
    decay: Control<Seconds>,
    damping: Control<Mix>,
    bandwidth: Control<Hz>,
    diffusion: Control<Mix>,
    depth: Control<Mix>,
    rate: Control<Hz>,
    frozen: Choice<bool>,
}

impl<F: Float> Engine<F> for PlateEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = [
            read(&self.decay, reading),
            read(&self.damping, reading),
            read(&self.bandwidth, reading),
            read(&self.diffusion, reading),
            read(&self.depth, reading),
            read(&self.rate, reading),
            self.frozen.step(),
        ];
        if self.designed.update(values) {
            self.reverb
                .retarget_clamped(&aim(core::array::from_fn(|n| values[n])));
            self.reverb.set_frozen(self.frozen.value());
        }
    }

    fn jump(&mut self) {
        self.reverb.jump_to_target();
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.decay.is_silent(inputs)
            && self.damping.is_silent(inputs)
            && self.bandwidth.is_silent(inputs)
            && self.diffusion.is_silent(inputs)
            && self.depth.is_silent(inputs)
            && self.rate.is_silent(inputs)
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
        StatefulProcessor::is_ramping(&self.reverb)
    }

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
