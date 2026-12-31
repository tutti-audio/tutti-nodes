//! The shimmer node.

use crate::fdn::{Network, NetworkCells, SizeMove, aim, layout, line_count};
use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_reverb::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_reverb::{MaxDecay, Shimmer as Dsp};
use tutti_dsp_stft::{ColaGeometry, FftFloat, HopSize, PitchShift, StftGeometry, WindowLength};
use tutti_graph_controls::{Control, DesignedValues, LinearLaw, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Mix, Samples, Seconds, StereoWidth, Tail};

/// The window of the shifter, 1024 frames: what the dsp suggests at 48 kHz.
const WINDOW: WindowLength = WindowLength::new(Samples::new(1_024)).unwrap();

/// The hop of the shifter's windows, a quarter of the window.
const HOP: HopSize = HopSize::new(Samples::new(256)).unwrap();

/// The knobs of a [`Shimmer`].
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it to its range when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct ShimmerControls {
    /// The decay time of the low frequencies, from 50 ms to the node's `max_decay`.
    ///
    /// A control input adds seconds.
    pub low: Param<Seconds>,
    /// The decay time of the middle frequencies, no longer than `low`.
    ///
    /// A control input adds seconds.
    pub mid: Param<Seconds>,
    /// The decay time of the high frequencies, no longer than `mid`.
    ///
    /// A control input adds seconds.
    pub high: Param<Seconds>,
    /// The size of the room, 0 to 1, as [`Fdn`](crate::Fdn)'s. A control input adds to it.
    pub size: Param<Mix>,
    /// How much the delay lines feed each other, 0 to 1. A control input adds to it.
    pub diffusion: Param<Mix>,
    /// How much the lengths of the delay lines wobble, 0 to 1. A control input adds to it.
    pub depth: Param<Mix>,
    /// How many times a second they wobble, 0.05 to 5 Hz. A control input moves it in octaves.
    pub rate: Param<Hz>,
    /// How much of the echo goes through the pitch shifter each time round, starting at one half.
    ///
    /// At 0 no pitch changes, at 1 all of it climbs. A control input adds to it.
    pub amount: Param<Mix>,
    /// Freezes the reverb: the loop stops losing level and new input is muted.
    ///
    /// The shifted part still dies away, so only an [`amount`](Self::amount) of 0 goes round for
    /// ever. It has no control input.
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

/// A shimmer reverb: a tail that keeps climbing in pitch.
///
/// It is a [`Fdn`](crate::Fdn) with a pitch shifter in its loop, so each trip round adds the
/// interval once more. An octave up is the usual choice. The output is the echoes alone, in stereo.
///
/// # Examples
///
/// A shimmer an octave up (1200 *cents*, hundredths of a semitone), and one click in:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::MaxDecay;
/// use tutti_nodes_reverb::{PitchShift, Shimmer};
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let octave = PitchShift::new(1_200.0).unwrap();
/// let (mut shimmer, knobs) =
///     Shimmer::<f32>::new(ChannelMap::MONO, 8, MaxDecay::DEFAULT, octave);
/// knobs.pre_delay.store(Seconds::new(0.02)); // 960 frames
///
/// let mut rig = NodeRig::prepare(&mut shimmer, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<12>()?;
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
/// | audio input 8 | the amount control input, mono |
/// | audio input 9 | the pre-delay control input, mono: seconds |
/// | audio input 10 | the width control input, mono |
/// | audio input 11 | the wet control input, mono: decibels |
/// | audio output 0 | the echoes, stereo |
///
/// # Choosing the settings
///
/// The interval and the shifter's window are fixed when the node is built. An interval far down is
/// moved up, as `PitchShifter` in `tutti-dsp-stft` explains. The other knobs start where
/// [`Fdn`](crate::Fdn)'s do, and the amount at one half.
///
/// # Latency, tail and idle
///
/// The node has no latency: the shifter's delay is inside the loop. After the input stops it rests
/// only once it is exactly silent inside, which can take far longer than its audible tail. A
/// lossless or frozen loop never rests. See [Resting and skipping](crate#resting-and-skipping).
///
/// A node first called after the graph started begins its wobble at that call.
#[derive(Debug)]
pub struct Shimmer<F> {
    map: ChannelMap,
    lines: usize,
    max_decay: MaxDecay,
    interval: PitchShift,
    window: WindowLength,
    hop: HopSize,
    cells: Cells,
    network: NetworkCells,
    amount: Param<Mix>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> Shimmer<F> {
    /// Creates a shimmer of `lines` delay lines that shifts by `interval` each trip, and its knobs.
    ///
    /// `lines` is kept from 1 to [`MAX_FDN_LINES`](crate::MAX_FDN_LINES), and `max_decay` is the
    /// longest decay time. The shifter's window is 1024 frames with a hop of 256; see
    /// [`with_window`](Self::with_window).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_reverb::MaxDecay;
    /// use tutti_nodes_reverb::{PitchShift, Shimmer};
    /// use tutti_units::Mix;
    ///
    /// let fifth = PitchShift::new(700.0).unwrap();
    /// let (_node, knobs) = Shimmer::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT, fifth);
    /// assert_eq!(knobs.amount.load(), Mix::new(0.5).unwrap());
    /// ```
    #[must_use]
    pub fn new(
        map: ChannelMap,
        lines: usize,
        max_decay: MaxDecay,
        interval: PitchShift,
    ) -> (Self, ShimmerControls) {
        let cells = Cells::new(true);
        let network = NetworkCells::new(max_decay);
        let amount = Param::new(Mix::clamped(0.5));
        let [low, mid, high] = network.decays.clone();
        let controls = ShimmerControls {
            low,
            mid,
            high,
            size: network.size.clone(),
            diffusion: network.diffusion.clone(),
            depth: network.depth.clone(),
            rate: network.rate.clone(),
            amount: amount.clone(),
            frozen: network.frozen.clone(),
            pre_delay: cells.pre_delay.clone(),
            width: cells.width.clone(),
            wet: cells.wet.clone(),
        };
        let node = Self {
            map,
            lines: line_count(lines),
            max_decay,
            interval,
            window: WINDOW,
            hop: HOP,
            cells,
            network,
            amount,
            float: PhantomData,
        };
        (node, controls)
    }

    /// Sets the shifter's window to `window` frames, one every `hop` frames.
    ///
    /// A longer window is smoother on low notes and blurs sharp sounds. A window and hop whose
    /// overlaps do not add to a constant are refused when the graph prepares the node.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_reverb::MaxDecay;
    /// use tutti_nodes_reverb::{HopSize, PitchShift, Shimmer, WindowLength};
    /// use tutti_units::Samples;
    ///
    /// let octave = PitchShift::new(1_200.0).unwrap();
    /// let (node, _knobs) = Shimmer::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT, octave);
    /// let smoother = node.with_window(
    ///     WindowLength::new(Samples::new(2_048)).unwrap(),
    ///     HopSize::new(Samples::new(512)).unwrap(),
    /// );
    /// # let _ = smoother;
    /// ```
    #[must_use]
    pub fn with_window(mut self, window: WindowLength, hop: HopSize) -> Self {
        self.window = window;
        self.hop = hop;
        self
    }
}

impl<F: Float + FftFloat> Node<F> for Shimmer<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let network = Network::declare(&mut ports, &self.network, self.max_decay);
        let amount = Control::declare(
            &mut ports,
            self.amount.clone(),
            LinearLaw,
            Mix::DRY..=Mix::WET,
        );
        let stage = Stage::declare(
            &mut ports,
            &self.cells,
            self.map,
            ChannelMap::STEREO,
            config,
        )?;
        let geometry = ColaGeometry::try_from(StftGeometry::new(rate, self.window, self.hop))
            .map_err(PrepareError::failed)?;
        let layout = layout(rate, self.lines, self.max_decay);
        let mut shimmer =
            Dsp::new(&layout, rate, self.interval, geometry).map_err(PrepareError::failed)?;
        let latency = shimmer.latency();
        ports.set_latency(latency);
        let values = network.values::<F>(None);
        let share = amount.value();
        shimmer.retarget_clamped(&aim(values));
        shimmer.set_frozen(network.frozen.value());
        shimmer.set_amount(Mix::clamped(share));
        shimmer.jump_to_target();
        let engine = ShimmerEngine {
            shimmer,
            designed: DesignedValues::new(values),
            size: SizeMove::new(values[3]),
            network,
            share: DesignedValues::new([share]),
            amount,
        };
        Ok(ports.finish(Reverb::new(engine, stage, latency, signal)))
    }
}

struct ShimmerEngine<F: Float + FftFloat> {
    shimmer: Dsp<F>,
    designed: DesignedValues<8>,
    network: Network,
    size: SizeMove,
    share: DesignedValues<1>,
    amount: Control<Mix>,
}

impl<F: Float + FftFloat> Engine<F> for ShimmerEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = self.network.values(reading);
        self.size.aim(values[3]);
        if self.designed.update(values) {
            self.shimmer.retarget_clamped(&aim(values));
            self.shimmer.set_frozen(self.network.frozen.value());
        }
        let share = read(&self.amount, reading);
        if self.share.update([share]) {
            self.shimmer.set_amount(Mix::clamped(share));
        }
    }

    fn jump(&mut self) {
        self.shimmer.jump_to_target();
        self.size.jump();
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.network.is_silent(inputs) && self.amount.is_silent(inputs)
    }

    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.shimmer.process(block)
    }

    // The dsp's tail bounds the sound at a floor, and a shimmer under it still rings: the node
    // reports by the exact rest alone.
    fn tail(&self) -> Tail {
        Tail::Unknown
    }

    fn is_at_rest(&self) -> bool {
        self.shimmer.is_at_rest()
    }

    fn advance(&mut self, frames: Samples) {
        self.shimmer.advance(frames);
    }

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.shimmer) || self.size.has_moved()
    }

    fn reset(&mut self) {
        self.shimmer.reset();
    }
}
