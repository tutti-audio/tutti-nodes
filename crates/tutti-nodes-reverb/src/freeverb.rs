//! The Freeverb node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_reverb::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_reverb::{Freeverb as Dsp, FreeverbControls as Aim};
use tutti_graph_controls::{Choice, Control, DesignedValues, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Latency, Mix, Samples, Seconds, StereoWidth, Tail};

/// The knobs of a [`Freeverb`].
///
/// Clones are the same knobs. A knob keeps what you wrote. The node limits it to its range when it
/// reads it.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_reverb::Freeverb;
/// use tutti_units::Mix;
///
/// let (_node, knobs) = Freeverb::<f32>::new(ChannelMap::STEREO);
/// knobs.damp.store(Mix::new(0.9).unwrap()); // a dark room
/// knobs.frozen.store(true); // keep the tail ringing
/// assert!(knobs.frozen.load());
/// ```
#[derive(Clone, Debug, Controls)]
pub struct FreeverbControls {
    /// The room size, 0 to 1. A bigger room rings longer. A control input adds to it.
    ///
    /// Each comb filter's loop gain is `room * 0.28 + 0.7`.
    pub room: Param<Mix>,
    /// The damping, 0 to 1: how fast the high frequencies die away. A control input adds to it.
    ///
    /// The pole of each comb's low-pass is `damp * 0.4`.
    pub damp: Param<Mix>,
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

/// Freeverb: a simple, warm room, set by its size and damping.
///
/// It is the reverb to start with. For a reverberation time in seconds use [`Fdn`](crate::Fdn).
///
/// Inside are eight damped comb filters and four all-pass filters for each output, whose lengths
/// differ by 23 frames at 44.1 kHz so that left and right sound apart.
///
/// The mean of the input's channels goes into a stereo output. The output is the echoes alone, at
/// Freeverb's own modest level (it scales its input by 0.015), so raise
/// [`wet`](FreeverbControls::wet) or mix to taste.
///
/// # Examples
///
/// One click in, and nothing comes back until the pre-delay and the room have passed. The node runs
/// alone here:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_reverb::Freeverb;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut room, knobs) = Freeverb::<f32>::new(ChannelMap::MONO);
/// knobs.pre_delay.store(Seconds::new(0.02)); // 960 frames
///
/// let mut rig = NodeRig::prepare(&mut room, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<6>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let mut heard = Vec::new();
/// for block in 0..8 {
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
/// | audio input 1 | the room control input, mono |
/// | audio input 2 | the damping control input, mono |
/// | audio input 3 | the pre-delay control input, mono: seconds |
/// | audio input 4 | the width control input, mono |
/// | audio input 5 | the wet control input, mono: decibels |
/// | audio output 0 | the echoes, stereo |
///
/// # Starting settings
///
/// The room and the damping start at one half, with no pre-delay, a width of 1 and a wet level of
/// 0 dB. New settings are reached as [Changing a control](crate#changing-a-control) says.
///
/// # Latency, tail and idle
///
/// The node has no latency. Its tail follows the room, the damping and the pre-delay. See
/// [Resting and skipping](crate#resting-and-skipping).
#[derive(Debug)]
pub struct Freeverb<F> {
    map: ChannelMap,
    room: Param<Mix>,
    damp: Param<Mix>,
    frozen: Param<bool>,
    cells: Cells,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Freeverb<F> {
    /// Creates a Freeverb for a signal with the channels of `map`, and its knobs.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_reverb::Freeverb;
    /// use tutti_units::Mix;
    ///
    /// let (_node, knobs) = Freeverb::<f32>::new(ChannelMap::STEREO);
    /// knobs.room.store(Mix::new(0.8).unwrap()); // a large room
    /// assert_eq!(knobs.room.load(), Mix::new(0.8).unwrap());
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, FreeverbControls) {
        let cells = Cells::new(true);
        let start = Aim::DEFAULT;
        let controls = FreeverbControls {
            room: Param::new(start.room),
            damp: Param::new(start.damp),
            frozen: Param::new(false),
            pre_delay: cells.pre_delay.clone(),
            width: cells.width.clone(),
            wet: cells.wet.clone(),
        };
        let node = Self {
            map,
            room: controls.room.clone(),
            damp: controls.damp.clone(),
            frozen: controls.frozen.clone(),
            cells,
            float: PhantomData,
        };
        (node, controls)
    }
}

fn aim(values: [f64; 2]) -> Aim {
    Aim {
        room: Mix::clamped(values[0]),
        damp: Mix::clamped(values[1]),
    }
}

impl<F: Float> Node<F> for Freeverb<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let room = Control::declare(
            &mut ports,
            self.room.clone(),
            LinearLaw,
            Mix::DRY..=Mix::WET,
        );
        let damp = Control::declare(
            &mut ports,
            self.damp.clone(),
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
        let frozen = ports.choice(self.frozen.clone());
        let designed = [room.value(), damp.value(), frozen.step()];
        let mut reverb = Dsp::new(config.sample_rate());
        reverb.retarget(&aim([designed[0], designed[1]]));
        reverb.set_frozen(frozen.value());
        reverb.jump_to_target();
        let engine = FreeverbEngine {
            reverb,
            designed: DesignedValues::new(designed),
            room,
            damp,
            frozen,
        };
        Ok(ports.finish(Reverb::new(engine, stage, Latency::ZERO, signal)))
    }
}

struct FreeverbEngine<F: Float> {
    reverb: Dsp<F>,
    designed: DesignedValues<3>,
    room: Control<Mix>,
    damp: Control<Mix>,
    frozen: Choice<bool>,
}

impl<F: Float> Engine<F> for FreeverbEngine<F> {
    fn aim(&mut self, reading: Reading<'_, '_, '_, F>) {
        let values = [
            read(&self.room, reading),
            read(&self.damp, reading),
            self.frozen.step(),
        ];
        if self.designed.update(values) {
            self.reverb.retarget(&aim([values[0], values[1]]));
            self.reverb.set_frozen(self.frozen.value());
        }
    }

    fn jump(&mut self) {
        self.reverb.jump_to_target();
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.room.is_silent(inputs) && self.damp.is_silent(inputs)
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
