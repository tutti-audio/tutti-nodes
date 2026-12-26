//! The Freeverb node.

use crate::stage::{Cells, Engine, Reading, Reverb, Stage, read};
use core::marker::PhantomData;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_reverb::{Freeverb as Dsp, FreeverbControls as Aim};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Mix, Samples, Seconds, StereoWidth, Tail};

/// The cells an app writes to move a [`Freeverb`]; clones share the cells.
///
/// Each control is kept in its range where the reverb reads it, after the control input has moved
/// it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct FreeverbControls {
    /// The room size, `0` to `1`: the loop gain of each comb is `room * 0.28 + 0.7`. A control input
    /// adds to it.
    pub room: Param<Mix>,
    /// The damping, `0` to `1`: the pole of the one-pole in each comb's loop is `damp * 0.4`. A
    /// control input adds to it.
    pub damp: Param<Mix>,
    /// Whether the reverb is frozen: the loop at gain one and the input muted, so what is in the
    /// reverb goes round for ever. The change ramps over 20 ms; the controls written while frozen
    /// apply when it thaws. A frozen reverb never reports idle. No control input moves it.
    pub frozen: Param<bool>,
    /// The pre-delay, `0` to [`MAX_PRE_DELAY`](crate::MAX_PRE_DELAY). A control input adds seconds.
    pub pre_delay: Param<Seconds>,
    /// The width of the stereo image, `0` (mono) to [`WIDTH_MAX`](crate::WIDTH_MAX); `1` leaves the
    /// reverb's own. A control input adds to it.
    pub width: Param<StereoWidth>,
    /// The level of the output in decibels, [`WET_MIN`](crate::WET_MIN) to
    /// [`WET_MAX`](crate::WET_MAX). A control input adds decibels.
    pub wet: Param<Db>,
}

/// Freeverb as a node: the signal, of any width, through a pre-delay and Freeverb's eight damped
/// combs and four all-passes a channel, into a stereo wet output.
///
/// The reverb is `tutti-dsp-reverb`'s `Freeverb`: the mean of the input's channels feeds both of the
/// output's channels, whose lines differ by 23 frames (at 44.1 kHz) so that the two are
/// decorrelated. The output is the wet signal alone, at Freeverb's own level (the input is scaled
/// by 0.015): the blend with the dry input is the graph's mix, and the wet level control moves the
/// level.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the room control input, mono, an offset added to the room;
/// 3. audio input 2: the damping control input, mono, an offset added to the damping;
/// 4. audio input 3: the pre-delay control input, mono, an offset in seconds;
/// 5. audio input 4: the width control input, mono, an offset added to the width;
/// 6. audio input 5: the wet control input, mono, an offset in decibels;
/// 7. audio output 0: the stereo wet signal.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The room and the damping start at one half, the pre-delay at none, the width at 1 and the wet
/// level at 0 dB. The reverb reads the room and the damping every 16 frames (counted from frame 0
/// of the graph's outputs, so the output does not depend on where the blocks were cut) and moves
/// them on ramps of its own over 20 ms. The pre-delay is aimed on the same grid and moves at no more
/// than the dsp delay's `DELAY_SLEW`, an eighth of a frame of delay per frame. The width scales the
/// difference of the two output channels against their sum: at 0 the two are the same signal, at 1
/// they are the reverb's, and the level and the width reach their values in 16 frames. The reverb's
/// freeze mode is the `frozen` setting.
///
/// # Latency, tail and idle
///
/// The latency is none: the pre-delay and the reverb are the effect. With the signal and every
/// control input silent the node reports idle when the reverb's tail has run, clearing the reverb
/// and the pre-delay in that call, or when every comb and all-pass and the pre-delay are exactly at
/// rest (`Freeverb::is_at_rest`), clearing nothing, whichever comes first, so that the calls the
/// renderer then skips and calls that would have reverberated silence give the same bits. The tail
/// is the dsp reverb's to the idle floor of 120 dB (`Freeverb::tail`), and the longest the
/// pre-delay can be at present, and follows the controls.
///
/// A write to a cell wakes a skipped node. The first call after a skip moves the chunk count and the
/// ramps of the reverb (`Freeverb::advance`), the pre-delay, the width and the level on by the frames
/// skipped, on the controls they had, before it reads a cell, so the output is that of a node called
/// all along. A node first called past frame 0 of the graph's outputs takes the frames before it as
/// skipped, so its chunks fall on the graph's multiples of 32, and takes its controls at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_reverb::Freeverb;
/// use tutti_units::Mix;
///
/// let (mut reverb, controls) = Freeverb::<f32>::new(ChannelMap::STEREO);
/// controls.room.store(Mix::new(0.8).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut reverb, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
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
    /// A Freeverb over a signal of `map`, and the cells that move it.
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
            Offset::Linear,
            Mix::DRY..=Mix::WET,
        );
        let damp = Control::declare(
            &mut ports,
            self.damp.clone(),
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
        let frozen = ports.setting(self.frozen.clone());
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
        Ok(ports.finish(Reverb::new(engine, stage, signal)))
    }
}

struct FreeverbEngine<F: Float> {
    reverb: Dsp<F>,
    designed: DesignedValues<3>,
    room: Control<Mix>,
    damp: Control<Mix>,
    frozen: Setting<bool>,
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

    fn reset(&mut self) {
        self.reverb.reset();
    }
}
