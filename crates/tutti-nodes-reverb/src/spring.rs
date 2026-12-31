//! The spring node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_reverb::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_reverb::{MaxDecay, SpringControls as Aim, SpringLayout, SpringReverb as Dsp};
use tutti_graph_controls::{Control, DesignedValues, LinearLaw, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Latency, Mix, Samples, Seconds, Tail};

/// The lowest tone, 20 Hz.
const TONE_MIN: Hz = Hz::new(20.0);

/// The knobs of a [`Spring`].
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it to its range when it
/// reads it.
#[derive(Clone, Debug, Controls)]
pub struct SpringControls {
    /// How long the sound takes to fall by 60 dB, from 50 ms to the layout's longest decay.
    ///
    /// It is the time of the slowest trip round the spring; other frequencies die at least as fast.
    /// A control input adds seconds.
    pub decay: Param<Seconds>,
    /// The brightness: the cutoff of a low-pass filter in the spring, from 20 Hz to half the sample
    /// rate.
    ///
    /// At half the sample rate there is no filtering. A control input moves it in octaves.
    pub tone: Param<Hz>,
    /// How much the echoes are smeared into a chirp: 0 gives plain echoes, 1 the most.
    ///
    /// A control input adds to it.
    pub dispersion: Param<Mix>,
    /// The gap before the reverb, 0 to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY).
    ///
    /// A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The level of the output in decibels.
    ///
    /// It goes from [`WET_MIN`](crate::WET_MIN) to [`WET_MAX`](crate::WET_MAX). A control input
    /// adds decibels.
    pub wet: Param<Db>,
}

/// A spring reverb: the boingy echo of the spring tank in a guitar amplifier.
///
/// Each echo arrives as a *chirp*, the high frequencies before the low ones. Each channel has its
/// own spring and none feeds another, so there is no width control. The output is the echoes alone.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_reverb::SpringLayout;
/// use tutti_nodes_reverb::Spring;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut spring, knobs) = Spring::<f32>::new(ChannelMap::MONO, SpringLayout::DEFAULT);
/// knobs.pre_delay.store(Seconds::new(0.02)); // 960 frames
///
/// let mut rig = NodeRig::prepare(&mut spring, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<6>()?;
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
/// | audio input 2 | the tone control input, mono: octaves |
/// | audio input 3 | the dispersion control input, mono |
/// | audio input 4 | the pre-delay control input, mono: seconds |
/// | audio input 5 | the wet control input, mono: decibels |
/// | audio output 0 | the echoes, with the signal's channels |
///
/// # Starting settings
///
/// A decay of 2 s, a tone of 4 kHz and full dispersion, with no pre-delay and a wet level of 0 dB.
///
/// # Algorithm
///
/// The model is that of Välimäki, Parker and Abel, "Parametric spring reverberation effect", *JAES*
/// 58(7/8), 2010. The dispersion sets all-pass coefficients up to 0.6 for the low frequencies and
/// 0.3 for the high.
///
/// # Latency, tail and idle
///
/// The node has no latency. Its tail follows the decay and the pre-delay. See
/// [Resting and skipping](crate#resting-and-skipping).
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
    /// Creates a spring on each channel of `map`, built from `layout`, and its knobs.
    ///
    /// The number of springs is the number of channels of `map`, whatever width `layout` names.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_dsp_reverb::SpringLayout;
    /// use tutti_nodes_reverb::Spring;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, knobs) = Spring::<f32>::new(ChannelMap::STEREO, SpringLayout::DEFAULT);
    /// assert_eq!(knobs.decay.load(), Seconds::new(2.0));
    /// ```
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
            LinearLaw,
            MaxDecay::MIN..=self.layout.max_decay().get(),
        );
        let tone = Control::declare(
            &mut ports,
            self.tone.clone(),
            OctaveLaw,
            Hz::new(TONE_MIN.get().min(0.5 * config.sample_rate().get()))
                ..=Hz::new(0.5 * config.sample_rate().get()),
        );
        let dispersion = Control::declare(
            &mut ports,
            self.dispersion.clone(),
            LinearLaw,
            Mix::DRY..=Mix::WET,
        );
        let stage = Stage::declare(&mut ports, &self.cells, self.map, self.map, config)?;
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
        Ok(ports.finish(Reverb::new(engine, stage, Latency::ZERO, signal)))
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

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.reverb)
    }

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
