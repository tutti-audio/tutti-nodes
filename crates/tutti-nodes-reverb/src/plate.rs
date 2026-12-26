//! The plate node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_reverb::{MaxDecay, PlateControls as Aim, PlateLayout, PlateReverb as Dsp};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Mix, Samples, Seconds, StereoWidth, Tail};

/// The lowest bandwidth, 10 Hz.
const BANDWIDTH_MIN: Hz = Hz::new(10.0);

/// The slowest rate of the modulation, 0.05 Hz.
const RATE_MIN: Hz = Hz::new(0.05);

/// The fastest rate of the modulation, 5 Hz.
const RATE_MAX: Hz = Hz::new(5.0);

/// The cells an app writes to move a [`Plate`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct PlateControls {
    /// The time the tank's loop of eight delays takes to fall 60 dB, from 50 ms to the `max_decay` the
    /// node was built with. The lattices make the slowest frequency take up to 1.75 times as long. A
    /// control input adds seconds.
    pub decay: Param<Seconds>,
    /// The damping, `0` to `1`: the pole of the one-pole low-pass in each half of the tank is
    /// `damping * 0.999`. A control input adds to it.
    pub damping: Param<Mix>,
    /// The input bandwidth: the cutoff of the one-pole low-pass the input goes through, from 10 Hz to
    /// 0.9 of Nyquist. A control input moves it in octaves.
    pub bandwidth: Param<Hz>,
    /// How diffuse the lattices are, `0` (plain delays) to `1` (the paper's coefficients). A control
    /// input adds to it.
    pub diffusion: Param<Mix>,
    /// The depth of the modulation of the two decay-diffusion-1 lattices: at `1` their delays move 16
    /// frames at 29761 Hz (scaled to the rate) either way, at `0` not at all. A control input adds to
    /// it.
    pub depth: Param<Mix>,
    /// The rate of that modulation, 0.05 Hz to 5 Hz. A control input moves it in octaves.
    pub rate: Param<Hz>,
    /// Whether the reverb is frozen: the loop at gain one and the input muted, so what is in the
    /// reverb goes round for ever. The change ramps over 20 ms; the controls written while frozen
    /// apply when it thaws. A frozen reverb never reports idle. No control input moves it.
    pub frozen: Param<bool>,
    /// The pre-delay, `0` to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY). A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the stereo image, `0` (mono) to [`WIDTH_MAX`](crate::WIDTH_MAX); `1` leaves the
    /// plate's own. A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the output in decibels, [`WET_MIN`](crate::WET_MIN) to
    /// [`WET_MAX`](crate::WET_MAX). A control input adds decibels.
    pub wet: Param<Db>,
}

/// A plate reverb as a node: the signal, of any width, through a pre-delay and Dattorro's plate, a
/// bandwidth filter, four input diffusers and a tank of two halves wired in a figure eight, into a
/// stereo wet output.
///
/// The reverb is `tutti-dsp-reverb`'s `PlateReverb` (Jon Dattorro, "Effect Design, Part 1", *JAES*
/// 45(9), 1997): the mean of the input's channels feeds the plate, and seven taps inside the tank
/// feed each of the two output channels. The output is the wet signal alone: the blend with the dry
/// input is the graph's mix.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the decay control input, mono, an offset in seconds;
/// 3. audio input 2: the damping control input, mono, an offset added to the damping;
/// 4. audio input 3: the bandwidth control input, mono, an offset in octaves;
/// 5. audio inputs 4 and 5: the diffusion and depth control inputs, mono, offsets added to each;
/// 6. audio input 6: the rate control input, mono, an offset in octaves;
/// 7. audio input 7: the pre-delay control input, mono, an offset in seconds;
/// 8. audio input 8: the width control input, mono, an offset added to the width;
/// 9. audio input 9: the wet control input, mono, an offset in decibels;
/// 10. audio output 0: the stereo wet signal.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The controls start at the paper's table: a decay of 1.8 s, a damping of 0.0005, a bandwidth of
/// 20 kHz, full diffusion and no modulation (a depth of 0, a rate of 1 Hz), and the pre-delay at
/// none, the width at 1 and the level at 0 dB. The reverb reads the controls every 16 frames
/// (counted from frame 0 of the graph's outputs, so the output does not depend on where the blocks
/// were cut) and moves them on ramps of its own over 20 ms; the pre-delay moves at no more than the
/// dsp delay's `DELAY_SLEW`. The reverb's freeze mode is the `frozen` setting.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and every control input silent the node reports idle when
/// the plate's tail has run, clearing the plate and the pre-delay in that call, or when the plate
/// and the pre-delay are exactly at rest (`PlateReverb::is_at_rest`), clearing nothing, whichever
/// comes first. The tail is the dsp's `PlateReverb::tail` to the idle floor of 120 dB, and the
/// longest the pre-delay can be at present, and follows the controls; where the dsp proves none
/// (`Tail::Unknown`, a modulation that costs more per trip than the decay takes away) only the
/// exact rest reports. A frozen plate that keeps sound is never at rest and never reports.
///
/// A write to a cell wakes a skipped node. The modulation's phase runs with the chunks of 32 frames
/// since the plate was last cleared. The first call after a skip moves the plate
/// (`PlateReverb::advance`), the pre-delay, the width and the level on by the frames skipped, on the
/// controls they had, before it reads a cell, so the plate that was skipped and the plate that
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
/// use tutti_nodes_reverb::Plate;
/// use tutti_units::Seconds;
///
/// let (mut plate, controls) = Plate::<f32>::new(ChannelMap::MONO, MaxDecay::DEFAULT);
/// controls.decay.store(Seconds::new(3.0));
/// let (declaration, _processor) = prepare_alone(&mut plate, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 10);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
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
    /// A plate over a signal of `map`, whose decay stops at `max_decay`, and the cells that move it.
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

/// The dsp controls for the decay in seconds, the damping, the bandwidth in hertz, the diffusion, the
/// depth and the rate, in that order.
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
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let decay = Control::declare(
            &mut ports,
            self.decay.clone(),
            Offset::Linear,
            MaxDecay::MIN..=self.max_decay.get(),
        );
        let damping = Control::declare(
            &mut ports,
            self.damping.clone(),
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
        let top = Hz::new(0.45 * config.sample_rate().get());
        let bandwidth = Control::declare(
            &mut ports,
            self.bandwidth.clone(),
            Offset::Octaves,
            BANDWIDTH_MIN..=top,
        );
        let diffusion = Control::declare(
            &mut ports,
            self.diffusion.clone(),
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
        let depth = Control::declare(
            &mut ports,
            self.depth.clone(),
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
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
        let mut reverb = Dsp::new(&PlateLayout::new(self.max_decay), config.sample_rate());
        let frozen = ports.setting(self.frozen.clone());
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
        Ok(ports.finish(Reverb::new(engine, stage, signal)))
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
    frozen: Setting<bool>,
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

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
