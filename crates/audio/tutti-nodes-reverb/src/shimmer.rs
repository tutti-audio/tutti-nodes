//! The shimmer node.

use crate::fdn::{Network, NetworkCells, aim, layout, line_count};
use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_reverb::{MaxDecay, Shimmer as Dsp};
use tutti_dsp_stft::{ColaGeometry, FftFloat, HopSize, PitchShift, StftGeometry, WindowLength};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::Param;
use tutti_units::{Db, Hz, Mix, Samples, Seconds, StereoWidth, Tail};

/// The window of the shifter, 1024 frames: what the dsp suggests at 48 kHz.
const WINDOW: WindowLength = WindowLength::new(Samples::new(1_024)).unwrap();

/// The hop of the shifter's windows, a quarter of the window.
const HOP: HopSize = HopSize::new(Samples::new(256)).unwrap();

/// The cells an app writes to move a [`Shimmer`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct ShimmerControls {
    /// The time to fall 60 dB at DC and in the low band, from [`MaxDecay::MIN`] (50 ms) to the
    /// `max_decay` the node was built with. A control input adds seconds.
    pub low: Param<Seconds>,
    /// The time in the mid band, no longer than `low`. A control input adds seconds.
    pub mid: Param<Seconds>,
    /// The time at Nyquist and in the high band, no longer than `mid`. A control input adds
    /// seconds.
    pub high: Param<Seconds>,
    /// The size of the network, `0` to `1`, as [`Fdn`](crate::Fdn)'s. A control input adds to it.
    pub size: Param<Mix>,
    /// How much the lines mix, `0` to `1`. A control input adds to it.
    pub diffusion: Param<Mix>,
    /// The depth of the modulation of the lines' lengths, `0` to `1`. A control input adds to it.
    pub depth: Param<Mix>,
    /// The rate of the modulation, 0.05 Hz to 5 Hz. A control input moves it in octaves.
    pub rate: Param<Hz>,
    /// The share of the lines' feedback that goes through the shifter: `0` is the network with a
    /// delay in its feedback, `1` shifts all of it. Starts at one half. A control input adds to
    /// it.
    pub amount: Param<Mix>,
    /// Whether the reverb is frozen: the loop at gain one and the input muted. The shifted part
    /// still loses what the dsp's bound takes, so only an `amount` of 0 goes round for ever. No
    /// control input moves it.
    pub frozen: Param<bool>,
    /// The pre-delay, `0` to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY). A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the stereo image, `0` (mono) to [`WIDTH_MAX`](crate::WIDTH_MAX). A control
    /// input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the output in decibels, [`WET_MIN`](crate::WET_MIN) to
    /// [`WET_MAX`](crate::WET_MAX). A control input adds decibels.
    pub wet: Param<Db>,
}

/// A shimmer reverb as a node: the signal, of any width, through a pre-delay and a feedback delay
/// network in whose feedback part of the sound goes through a pitch shifter, so that each trip
/// round the lines adds the interval again, into a stereo wet output.
///
/// The reverb is `tutti-dsp-reverb`'s `Shimmer` over its table of line lengths near primes, as
/// [`Fdn`](crate::Fdn)'s. The interval and the shifter's window are fixed when the node is built,
/// because the dsp's gain bound and loop delay follow from them; a frame cannot step past its
/// window, so an interval far down is moved up as the dsp's `PitchShifter` says. The output is the
/// wet signal alone: the blend with the dry input is the graph's mix.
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
/// 5. audio input 8: the amount control input, mono, an offset added to the amount;
/// 6. audio input 9: the pre-delay control input, mono, an offset in seconds;
/// 7. audio input 10: the width control input, mono, an offset added to the width;
/// 8. audio input 11: the wet control input, mono, an offset in decibels;
/// 9. audio output 0: the stereo wet signal.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The network's controls start where [`Fdn`](crate::Fdn)'s do and the amount at one half. They
/// are read every 16 frames (counted from frame 0 of the graph's outputs, so the output does not
/// depend on where the blocks were cut) and moved on ramps of the dsp's own over 20 ms.
///
/// # Latency and idle
///
/// The latency is the dsp's, none: the delay of the shifter is in the loop. After the input stops
/// the sound rings for the dsp's `Shimmer::tail`, but the node **never reports idle**. The dsp
/// cannot move a shimmer on over frames it was not given (the phases of its modulation, its chunks
/// and its shifter's frames go on with every frame), and states no exact rest of the lines, the
/// delayed feedback and the shifter together, so a skipped call could not give the bits of a call
/// on silence.
///
/// A node first called past frame 0 of the graph's outputs starts its phases there.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::MaxDecay;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_reverb::{PitchShift, Shimmer};
///
/// let octave = PitchShift::new(1_200.0).unwrap();
/// let (mut shimmer, _controls) =
///     Shimmer::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT, octave);
/// let (declaration, _processor) = prepare_alone(&mut shimmer, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 12);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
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
    /// A shimmer of `lines` lines (from 1 to [`MAX_FDN_LINES`](crate::MAX_FDN_LINES), clamped to
    /// them) over a signal of `map`, whose decays stop at `max_decay` and whose feedback moves by
    /// `interval` each trip, and the cells that move it. The shifter's window is 1024 frames with
    /// a hop of 256.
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

    /// The same shimmer whose shifter runs on windows of `window` frames, `hop` apart. A pair
    /// whose windows do not add to a constant is refused when the node is prepared.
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
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
        let stage = Stage::declare(
            &mut ports,
            &self.cells,
            self.map,
            ChannelMap::STEREO,
            config,
        );
        let geometry = ColaGeometry::try_from(StftGeometry::new(rate, self.window, self.hop))
            .map_err(PrepareError::failed)?;
        let layout = layout(rate, self.lines, self.max_decay);
        let mut shimmer =
            Dsp::new(&layout, rate, self.interval, geometry).map_err(PrepareError::failed)?;
        ports.set_latency(shimmer.latency());
        let values = network.values::<F>(None);
        let share = amount.value();
        shimmer.retarget_clamped(&aim(values));
        shimmer.set_frozen(network.frozen.value());
        shimmer.set_amount(Mix::clamped(share));
        shimmer.jump_to_target();
        let engine = ShimmerEngine {
            shimmer,
            designed: DesignedValues::new(values),
            network,
            share: DesignedValues::new([share]),
            amount,
        };
        Ok(ports.finish(Reverb::new(engine, stage, signal)))
    }
}

struct ShimmerEngine<F: Float + FftFloat> {
    shimmer: Dsp<F>,
    designed: DesignedValues<8>,
    network: Network,
    share: DesignedValues<1>,
    amount: Control<Mix>,
}

impl<F: Float + FftFloat> Engine<F> for ShimmerEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = self.network.values(reading);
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
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.network.is_silent(inputs) && self.amount.is_silent(inputs)
    }

    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.shimmer.process(block)
    }

    // The dsp's tail bounds the sound, but a shimmer that was skipped could not be moved on, so
    // the node is given no figure it could report by.
    fn tail(&self) -> Tail {
        Tail::Unknown
    }

    // The dsp states no rest of the lines, the delayed feedback and the shifter together.
    fn is_at_rest(&self) -> bool {
        false
    }

    // Never skipped, since it never reports.
    fn advance(&mut self, _frames: Samples) {}

    fn reset(&mut self) {
        self.shimmer.reset();
    }
}
