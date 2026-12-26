//! The spring node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_reverb::{MaxDecay, SpringControls as Aim, SpringLayout, SpringReverb as Dsp};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Mix, Samples, Seconds, Tail};

/// The lowest tone, 20 Hz.
const TONE_MIN: Hz = Hz::new(20.0);

/// The cells an app writes to move a [`Spring`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct SpringControls {
    /// The time the slowest trip of the loop takes to fall 60 dB, from 50 ms to the layout's longest
    /// decay. The other trips of the chirp are shorter and fall at least as fast. A control input adds
    /// seconds.
    pub decay: Param<Seconds>,
    /// The cutoff of the loop's one-pole low-pass, from 20 Hz to Nyquist (where it is no filter). A
    /// control input moves it in octaves.
    pub tone: Param<Hz>,
    /// How far the chirp is dispersed, `0` (a plain delay) to `1` (the dsp's all-pass coefficients of
    /// 0.6 for the low cascade and 0.3 for the high). A control input adds to it.
    pub dispersion: Param<Mix>,
    /// The pre-delay, `0` to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY). A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The level of the output in decibels, [`WET_MIN`](crate::WET_MIN) to
    /// [`WET_MAX`](crate::WET_MAX). A control input adds decibels.
    pub wet: Param<Db>,
}

/// A spring reverb as a node: echoes that arrive as a chirp, the highs before the lows, after a
/// pre-delay.
///
/// The reverb is `tutti-dsp-reverb`'s `SpringReverb` (Valimaki, Parker and Abel, "Parametric spring
/// reverberation effect", *JAES* 58(7/8), 2010) with a spring of its own on each channel: channel
/// `c` of the input feeds spring `c` and leaves as channel `c` of the output, and no channel feeds
/// another. The signal's width, the stages and the loop's length come from the signal's
/// [`ChannelMap`] and the [`SpringLayout`] given to [`new`](Self::new). The output is the wet signal
/// alone: the blend with the dry input is the graph's mix. The springs have no stereo image to
/// widen, so the node has no width control.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the decay control input, mono, an offset in seconds;
/// 3. audio input 2: the tone control input, mono, an offset in octaves;
/// 4. audio input 3: the dispersion control input, mono, an offset added to the dispersion;
/// 5. audio input 4: the pre-delay control input, mono, an offset in seconds;
/// 6. audio input 5: the wet control input, mono, an offset in decibels;
/// 7. audio output 0: the wet signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The controls start at the dsp's: a decay of 2 s, a tone of 4 kHz and full dispersion, with the
/// pre-delay at none and the level at 0 dB. The reverb reads them every 16 frames (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut) and
/// moves them on ramps of its own over 20 ms; the pre-delay moves at no more than the dsp delay's
/// `DELAY_SLEW`.
///
/// # Latency, tail and idle
///
/// The latency is none: the echoes are the effect. With the signal and every control input silent
/// the node reports idle when the spring's tail has run, clearing the springs and the pre-delay in
/// that call, or when they are exactly at rest (`SpringReverb::is_at_rest`), clearing nothing,
/// whichever comes first, so that the calls the renderer then skips and calls that would have run on
/// silence give the same bits. The tail is the dsp's `SpringReverb::tail` to the idle floor of
/// 120 dB, and the longest the pre-delay can be at present, and follows the controls.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the spring
/// (`SpringReverb::advance`: the chunk count and the ramps), the pre-delay and the level on by the
/// frames skipped, on the controls they had, before it reads a cell, so the output is that of a node
/// called all along. A node first called past frame 0 of the graph's outputs takes the frames before
/// it as skipped, so its chunks fall on the graph's multiples of 32, and takes its controls at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::SpringLayout;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_reverb::Spring;
/// use tutti_units::Seconds;
///
/// let (mut spring, controls) = Spring::<f32>::new(ChannelMap::STEREO, SpringLayout::DEFAULT);
/// controls.decay.store(Seconds::new(3.0));
/// let (declaration, _processor) = prepare_alone(&mut spring, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Spring<F> {
    map: ChannelMap,
    layout: SpringLayout,
    cells: Cells,
    decay: Param<Seconds>,
    tone: Param<Hz>,
    dispersion: Param<Mix>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Spring<F> {
    /// A spring of `layout` on each channel of a signal of `map` (the layout's width is the map's),
    /// and the cells that move it.
    #[must_use]
    pub fn new(map: ChannelMap, layout: SpringLayout) -> (Self, SpringControls) {
        let cells = Cells::new(false);
        let start = Aim::DEFAULT;
        let controls = SpringControls {
            decay: Param::new(start.decay.unwrap_or(layout.max_decay().get())),
            tone: Param::new(start.tone),
            dispersion: Param::new(start.dispersion),
            pre_delay: cells.pre_delay.clone(),
            wet: cells.wet.clone(),
        };
        let node = Self {
            map,
            layout: layout.with_width(map.channels()),
            decay: controls.decay.clone(),
            tone: controls.tone.clone(),
            dispersion: controls.dispersion.clone(),
            cells,
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the decay in seconds, the tone in hertz and the dispersion, in that order.
fn aim(values: [f64; 3]) -> Aim {
    Aim {
        decay: Some(Seconds::new(values[0])),
        tone: Hz::new(values[1]),
        dispersion: Mix::clamped(values[2]),
    }
}

impl<F: Float> Node<F> for Spring<F> {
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
            MaxDecay::MIN..=self.layout.max_decay().get(),
        );
        let tone = Control::declare(
            &mut ports,
            self.tone.clone(),
            Offset::Octaves,
            TONE_MIN..=Hz::new(0.5 * config.sample_rate().get()),
        );
        let dispersion = Control::declare(
            &mut ports,
            self.dispersion.clone(),
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
        let stage = Stage::declare(&mut ports, &self.cells, self.map, self.map, config);
        let mut reverb =
            Dsp::new(&self.layout, config.sample_rate()).map_err(PrepareError::failed)?;
        let designed = [decay.value(), tone.value(), dispersion.value()];
        reverb.retarget_clamped(&aim(designed));
        reverb.jump_to_target();
        let engine = SpringEngine {
            reverb,
            designed: DesignedValues::new(designed),
            decay,
            tone,
            dispersion,
        };
        Ok(ports.finish(Reverb::new(engine, stage, signal)))
    }
}

struct SpringEngine<F: Float> {
    reverb: Dsp<F>,
    designed: DesignedValues<3>,
    decay: Control<Seconds>,
    tone: Control<Hz>,
    dispersion: Control<Mix>,
}

impl<F: Float> Engine<F> for SpringEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = [
            read(&self.decay, reading),
            read(&self.tone, reading),
            read(&self.dispersion, reading),
        ];
        if self.designed.update(values) {
            self.reverb.retarget_clamped(&aim(values));
        }
    }

    fn jump(&mut self) {
        self.reverb.jump_to_target();
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.decay.is_silent(inputs)
            && self.tone.is_silent(inputs)
            && self.dispersion.is_silent(inputs)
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
