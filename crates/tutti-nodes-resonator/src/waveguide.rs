//! The waveguide string.

use crate::runner::{GRID, MAX_DECAY, Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{
    DecayStretch, Inharmonicity, LowestPitch, StringLoss, WaveguideControls,
};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Normalized, Samples, Seconds, Tail};

/// The cells an app writes to move a [`WaveguideString`]; clones share the cells. Positions run
/// from the nut (0) to the bridge (1).
#[derive(Clone, Debug)]
pub struct WaveguideStringControls {
    /// The pitch, clamped to the node's lowest up to an eighth of the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// The time to -60 dB, not counting what the end filters take, clamped to 0 up to
    /// [`MAX_DECAY`]. A control input adds seconds to it.
    pub decay: Param<Seconds>,
    /// Where the excitation enters. A control input adds to it.
    pub excitation: Param<Normalized>,
    /// Where the output is read. A control input adds to it.
    pub pickup: Param<Normalized>,
}

/// A string as two travelling waves between a nut and a bridge, over tutti-dsp-waveguide's
/// `WaveguideString`: excited at one position and read at another.
///
/// # Ports
///
/// 1. audio input 0: the excitation, mono;
/// 2. audio inputs 1 to 4: the control inputs of the frequency (octaves), the decay (seconds),
///    the excitation position and the pickup position, mono;
/// 3. audio output 0: the string at the pickup, mono.
///
/// The controls are read on the [`GRID`]; the pitch glides to a new value over the
/// same frames.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once its inputs are silent and either the string is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) has passed,
/// which it clears the string after. Once the input has stopped, what it stores is
/// dropped as soon as it cannot reach the floor (the crate's "What a resonator stores"), which
/// for most inputs is far sooner. A NaN or an infinity in the input is passed on and the string
/// is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::WaveguideString;
/// use tutti_units::{Hz, Normalized, Seconds};
///
/// let (mut string, controls) = WaveguideString::<f32>::new(Hz::new(82.4), Seconds::new(4.0));
/// controls.pickup.store(Normalized::new(0.9).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut string, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct WaveguideString<F> {
    lowest: LowestPitch,
    cells: WaveguideStringControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> WaveguideString<F> {
    /// A string of `frequency` that rings for `decay`, and the cells that move it, at the dsp's
    /// default positions and [`LowestPitch::DEFAULT`].
    #[must_use]
    pub fn new(frequency: Hz, decay: Seconds) -> (Self, WaveguideStringControls) {
        let controls = WaveguideStringControls {
            frequency: Param::new(frequency),
            decay: Param::new(decay),
            excitation: Param::new(WaveguideControls::DEFAULT.excitation),
            pickup: Param::new(WaveguideControls::DEFAULT.pickup),
        };
        let node = Self {
            lowest: LowestPitch::DEFAULT,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The string with room for pitches down to `lowest`.
    #[must_use]
    pub const fn with_lowest(mut self, lowest: LowestPitch) -> Self {
        self.lowest = lowest;
        self
    }
}

impl<F: Float> Node<F> for WaveguideString<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let frequency = Control::declare(
            &mut ports,
            self.cells.frequency.clone(),
            Offset::Octaves,
            self.lowest.get()..=Hz::new(rate.get() / 8.0),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            Offset::Linear,
            Seconds::ZERO..=MAX_DECAY,
        );
        let mut position = |cell: &Param<Normalized>| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
                Normalized::MIN..=Normalized::MAX,
            )
        };
        let excitation = position(&self.cells.excitation);
        let pickup = position(&self.cells.pickup);
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            frequency.value(),
            decay.value(),
            excitation.value(),
            pickup.value(),
        ];
        let mut string = Waveguide {
            string: dsp::WaveguideString::new(self.lowest, rate),
            frequency,
            decay,
            excitation,
            pickup,
            designed: DesignedValues::new(values),
        };
        string.string.retarget(&controls(values));
        Ok(ports.finish(Runner::new(string, signal, out, cx.config())))
    }
}

fn controls([frequency, decay, excitation, pickup]: [f64; 4]) -> WaveguideControls {
    WaveguideControls {
        frequency: Hz::new(frequency),
        decay: Some(Seconds::new(decay)),
        excitation: Normalized::clamped(excitation),
        pickup: Normalized::clamped(pickup),
        inharmonicity: Inharmonicity::NONE,
        loss: StringLoss::Average(DecayStretch::AVERAGE),
    }
}

struct Waveguide<F> {
    string: dsp::WaveguideString<F>,
    frequency: Control<Hz>,
    decay: Control<Seconds>,
    excitation: Control<Normalized>,
    pickup: Control<Normalized>,
    designed: DesignedValues<4>,
}

impl<F: Float> Resonator<F> for Waveguide<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.decay.is_silent(inputs)
            && self.excitation.is_silent(inputs)
            && self.pickup.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.decay.value_at(inputs, frame),
                self.excitation.value_at(inputs, frame),
                self.pickup.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.decay.value(),
                self.excitation.value(),
                self.pickup.value(),
            ],
        };
        if self.designed.update(values) {
            // With no inputs to read, the node is being added: there is nothing to glide from.
            match at {
                Some(_) => self
                    .string
                    .retarget_in(&controls(values), Samples::new(GRID)),
                None => self.string.retarget(&controls(values)),
            }
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.string.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| self.string.process(signal))
    }

    fn tail(&self) -> Tail {
        self.string.tail(Idle::FLOOR)
    }

    fn holds_nothing(&self) -> bool {
        self.string.tail_now(floor()) == Tail::None
    }

    fn is_at_rest(&self) -> bool {
        self.string.is_at_rest()
    }

    fn reset(&mut self) {
        self.string.reset();
    }
}
