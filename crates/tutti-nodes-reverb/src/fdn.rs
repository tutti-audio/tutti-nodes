//! The feedback delay network node.

use crate::stage::{Cells, Engine, Reverb, Stage};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_reverb::{FdnControls as Aim, FdnLayout, FdnReverb as Dsp, MAX_LINES, MaxDecay};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Aimed, Control, Offset, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Db, Hz, Mix, Seconds, StereoWidth, Tail};

/// The most lines a network of the node has: the dsp's table of line lengths holds sixteen.
pub const MAX_FDN_LINES: usize = 16;

/// The slowest rate of the modulation, 0.05 Hz.
const RATE_MIN: Hz = Hz::new(0.05);

/// The fastest rate of the modulation, 5 Hz.
const RATE_MAX: Hz = Hz::new(5.0);

/// The cells an app writes to move an [`Fdn`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug)]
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
/// The latency is none. With the signal and every control input silent for the network's tail the
/// node reports idle and clears the network and the pre-delay in that call, in this call and in
/// every silent call after it. The tail is the dsp's `FdnReverb::tail` to 60 dB, doubled to the idle
/// floor of 120 dB by [`Idle::from_60_db`], and the longest the pre-delay can be at present, and
/// follows the controls.
///
/// The modulation's phase runs with the chunks of 32 frames since the network was last cleared, and
/// the dsp has no way to move it on by the frames a skipped call would have rendered. The node
/// reports idle all the same, because the clear that comes with every report starts the phase again
/// at 0: the network that was skipped and the network that rendered silence both start the first
/// call after the report at phase 0 with every line empty, and give the same bits. The phase of the
/// modulation therefore restarts after each idle report, which no listener can hear, because the
/// network is empty then.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::MaxDecay;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_reverb::Fdn;
/// use tutti_units::Seconds;
///
/// let (mut reverb, controls) = Fdn::<f32>::new(ChannelMap::STEREO, 8, MaxDecay::DEFAULT);
/// controls.mid.store(Seconds::new(1.5));
/// let (declaration, _processor) = reverb.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 11);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Fdn<F> {
    map: ChannelMap,
    lines: usize,
    max_decay: MaxDecay,
    cells: Cells,
    decays: [Param<Seconds>; 3],
    size: Param<Mix>,
    diffusion: Param<Mix>,
    depth: Param<Mix>,
    rate: Param<Hz>,
    frozen: Param<bool>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fdn<F> {
    /// A network of `lines` lines (from 1 to [`MAX_FDN_LINES`], clamped to them) over a signal of
    /// `map`, whose decays stop at `max_decay`, and the cells that move it.
    #[must_use]
    pub fn new(map: ChannelMap, lines: usize, max_decay: MaxDecay) -> (Self, FdnControls) {
        let cells = Cells::new(true);
        let start = Aim::DEFAULT;
        let seconds = |decay: Option<Seconds>| Param::new(decay.unwrap_or(max_decay.get()));
        let controls = FdnControls {
            low: seconds(start.low),
            mid: seconds(start.mid),
            high: seconds(start.high),
            size: Param::new(start.size),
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
            lines: lines.clamp(1, MAX_FDN_LINES.min(MAX_LINES)),
            max_decay,
            decays: [
                controls.low.clone(),
                controls.mid.clone(),
                controls.high.clone(),
            ],
            size: controls.size.clone(),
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

/// The dsp controls for the low, mid and high decay in seconds, the size, the diffusion, the depth
/// and the rate, in that order. The bands fall in order: the mid is no longer than the low and the
/// high no longer than the mid.
fn aim(values: [f64; 7]) -> Aim {
    let low = values[0];
    let mid = values[1].min(low);
    let high = values[2].min(mid);
    Aim {
        low: Some(Seconds::new(low)),
        mid: Some(Seconds::new(mid)),
        high: Some(Seconds::new(high)),
        size: Mix::clamped(values[3]),
        diffusion: Mix::clamped(values[4]),
        depth: Mix::clamped(values[5]),
        rate: Hz::new(values[6]),
    }
}

impl<F: Float> Node<F> for Fdn<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let decay_range = MaxDecay::MIN..=self.max_decay.get();
        let decays = self
            .decays
            .clone()
            .map(|cell| Control::declare(&mut ports, cell, Offset::Linear, decay_range.clone()));
        let mut unit = |cell: &Param<Mix>| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
                Mix::DRY..=Mix::WET,
            )
        };
        let (size, diffusion, depth) = (unit(&self.size), unit(&self.diffusion), unit(&self.depth));
        let rate = Control::declare(
            &mut ports,
            self.rate.clone(),
            Offset::Octaves,
            RATE_MIN..=RATE_MAX,
        );
        let stage = Stage::declare(
            &mut ports,
            &self.cells,
            self.map,
            ChannelMap::STEREO,
            config,
        );
        let layout = FdnLayout::tuned(config.sample_rate(), self.lines)
            .with_width(ChannelCount::STEREO)
            .with_max_decay(self.max_decay);
        let mut reverb = Dsp::new(&layout, config.sample_rate()).map_err(PrepareError::failed)?;
        let frozen = Setting::new(self.frozen.clone());
        let aimed = [
            decays[0].value(),
            decays[1].value(),
            decays[2].value(),
            size.value(),
            diffusion.value(),
            depth.value(),
            rate.value(),
            frozen.step(),
        ];
        // The ranges keep every value finite and in order, which the network takes.
        let _ = reverb.retarget(&aim(core::array::from_fn(|n| aimed[n])));
        reverb.set_frozen(frozen.value());
        reverb.jump_to_target();
        let engine = FdnEngine {
            reverb,
            aimed: Aimed::new(aimed),
            decays,
            size,
            diffusion,
            depth,
            rate,
            frozen,
        };
        Ok((ports, Box::new(Reverb::new(engine, stage, signal))))
    }
}

struct FdnEngine<F: Float> {
    reverb: Dsp<F>,
    aimed: Aimed<8>,
    decays: [Control<Seconds>; 3],
    size: Control<Mix>,
    diffusion: Control<Mix>,
    depth: Control<Mix>,
    rate: Control<Hz>,
    frozen: Setting<bool>,
}

impl<F: Float> Engine<F> for FdnEngine<F> {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, jump: bool) {
        let values = [
            self.decays[0].at(inputs, frame),
            self.decays[1].at(inputs, frame),
            self.decays[2].at(inputs, frame),
            self.size.at(inputs, frame),
            self.diffusion.at(inputs, frame),
            self.depth.at(inputs, frame),
            self.rate.at(inputs, frame),
            self.frozen.step(),
        ];
        if self.aimed.moved(values) {
            // The ranges keep every value finite and in order, which the network takes; a refusal
            // leaves the network at the target it had.
            let _ = self
                .reverb
                .retarget(&aim(core::array::from_fn(|n| values[n])));
            self.reverb.set_frozen(self.frozen.value());
        }
        if jump {
            self.reverb.jump_to_target();
        }
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.decays.iter().all(|d| d.is_silent(inputs))
            && self.size.is_silent(inputs)
            && self.diffusion.is_silent(inputs)
            && self.depth.is_silent(inputs)
            && self.rate.is_silent(inputs)
    }

    fn run(&mut self, block: &mut Block<'_, F>) -> Result<(), BlockMismatch> {
        self.reverb.process(block)
    }

    fn tail(&self) -> Tail {
        Idle::from_60_db(self.reverb.tail())
    }

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
