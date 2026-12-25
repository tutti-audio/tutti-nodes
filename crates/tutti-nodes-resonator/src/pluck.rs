//! The plucked string.

use crate::runner::{GRID, MAX_DECAY, Resonator, Runner, floor, in_place};
use crate::string_loss::string_loss;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide::{
    DynamicsBandwidth, Inharmonicity, KarplusStrong, KarplusStrongControls, LowestPitch, StringLoss,
};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, SampleRate, Samples, Seconds, Tail};

/// The cells an app writes to move a [`PluckedString`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct PluckedStringControls {
    /// The pitch, clamped to the node's lowest up to a sixth of the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// The time to -60 dB at the fundamental, clamped to 0 up to [`MAX_DECAY`]; at 0 the string
    /// does not ring. With a [`StringLoss::Average`] it does not count what that filter takes, and
    /// with a [`StringLoss::OnePole`] it is the time at 0 Hz. A control input adds seconds to it.
    pub decay: Param<Seconds>,
}

/// A plucked string, over tutti-dsp-waveguide's `KarplusStrong`: the excitation enters a loop of
/// one period and comes round with its losses.
///
/// # Ports
///
/// 1. audio input 0: the excitation (a noise burst, an impulse), mono;
/// 2. audio inputs 1 and 2: the control inputs of the frequency (octaves) and the decay (seconds),
///    mono; [`with_high_decay`](PluckedString::with_high_decay) adds audio input 3, the high decay
///    time (seconds), mono;
/// 3. audio output 0: the string, mono. The excitation is in it, at its own frame.
///
/// The controls are read on the [`GRID`]; the pitch glides to a new value over the
/// same frames.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once its inputs are silent and either the loop is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) has passed,
/// which it clears the loop after. Once the input has stopped, what it stores is
/// dropped as soon as it cannot reach the floor (the crate's "What a resonator stores"), which
/// for most inputs is far sooner. A NaN or an infinity in the input is passed on and the loop is
/// cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{DynamicsBandwidth, PluckedString};
/// use tutti_units::{Hz, Seconds};
///
/// let (string, controls) = PluckedString::<f32>::new(Hz::new(196.0), Seconds::new(3.0));
/// let mut string = string.with_dynamics(DynamicsBandwidth::new(Hz::new(1_000.0)).unwrap());
/// controls.decay.store(Seconds::new(1.0));
/// let (declaration, _processor) = prepare_alone(&mut string, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct PluckedString<F> {
    lowest: LowestPitch,
    dynamics: Option<DynamicsBandwidth>,
    inharmonicity: Inharmonicity,
    loss: StringLoss,
    high_decay: Option<Param<Seconds>>,
    cells: PluckedStringControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> PluckedString<F> {
    /// A string of `frequency` that rings for `decay`, and the cells that move it: a nylon guitar
    /// string's losses, no dynamics filter, no stiffness, and [`LowestPitch::DEFAULT`].
    #[must_use]
    pub fn new(frequency: Hz, decay: Seconds) -> (Self, PluckedStringControls) {
        let controls = PluckedStringControls {
            frequency: Param::new(frequency),
            decay: Param::new(decay),
        };
        let node = Self {
            lowest: LowestPitch::DEFAULT,
            dynamics: None,
            inharmonicity: Inharmonicity::NONE,
            loss: StringLoss::default(),
            high_decay: None,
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

    /// The excitation through a one-pole low-pass of this bandwidth, the softness of the pluck.
    #[must_use]
    pub const fn with_dynamics(mut self, bandwidth: DynamicsBandwidth) -> Self {
        self.dynamics = Some(bandwidth);
        self
    }

    /// The string with the stiffness of `inharmonicity`, which spreads its partials.
    #[must_use]
    pub const fn with_inharmonicity(mut self, inharmonicity: Inharmonicity) -> Self {
        self.inharmonicity = inharmonicity;
        self
    }

    /// The string with what it loses beside its `decay`: a nylon guitar string's losses
    /// ([`StringLoss::default`]) unless this is called. [`StringLoss`] states what each takes and
    /// what `decay` is then the time of. A node built
    /// [`with_high_decay`](Self::with_high_decay) designs its loss from that cell, whichever of the
    /// two was called first.
    #[must_use]
    pub const fn with_loss(mut self, loss: StringLoss) -> Self {
        self.loss = loss;
        self
    }

    /// The string whose upper partials' decay an app moves: the loss is
    /// [`StringLoss::Fitted`], with `decay` the time to -60 dB at the fundamental and the returned
    /// cell's the time at 4 kHz, or at twice the pitch where that is higher, or at a quarter of the
    /// sample rate where that is lower. A time as long as `decay` or longer loses the same at
    /// every frequency, and one of 0 gives the strongest loss there is. A control input, mono,
    /// added after the others, adds seconds to the cell.
    /// [`GuitarStrings::upper_point`](crate::GuitarStrings::upper_point) gives the time a guitar string has there, so an app can
    /// start where the default loss is.
    ///
    /// ```
    /// use tutti_nodes_resonator::{GuitarStrings, PluckedString};
    /// use tutti_units::{Hz, SampleRate, Seconds};
    ///
    /// let (note, decay) = (Hz::new(196.0), Seconds::new(3.0));
    /// let own = GuitarStrings::Nylon.upper_point(note, decay, SampleRate::HZ_48000);
    /// let (string, _controls) = PluckedString::<f32>::new(note, decay);
    /// let (_string, high) = string.with_high_decay(own.time);
    /// // Muted: the upper partials die sooner.
    /// high.store(Seconds::new(0.1));
    /// ```
    #[must_use]
    pub fn with_high_decay(mut self, time: Seconds) -> (Self, Param<Seconds>) {
        let cell = Param::new(time);
        self.high_decay = Some(cell.clone());
        (self, cell)
    }
}

impl<F: Float> Node<F> for PluckedString<F> {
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
            self.lowest.get()..=Hz::new(rate.get() / 6.0),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            Offset::Linear,
            Seconds::ZERO..=MAX_DECAY,
        );
        let high_decay = self.high_decay.as_ref().map(|cell| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
                Seconds::ZERO..=MAX_DECAY,
            )
        });
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            frequency.value(),
            decay.value(),
            high_decay.as_ref().map_or(0.0, Control::value),
        ];
        let mut pluck = Pluck {
            string: KarplusStrong::new(self.lowest, rate),
            dynamics: self.dynamics,
            inharmonicity: self.inharmonicity,
            loss: self.loss,
            rate,
            frequency,
            decay,
            high_decay,
            designed: DesignedValues::new(values),
        };
        pluck.string.retarget(&pluck.controls(values));
        Ok(ports.finish(Runner::new(pluck, signal, out, cx.config())))
    }
}

struct Pluck<F> {
    string: KarplusStrong<F>,
    dynamics: Option<DynamicsBandwidth>,
    inharmonicity: Inharmonicity,
    loss: StringLoss,
    rate: SampleRate,
    frequency: Control<Hz>,
    decay: Control<Seconds>,
    high_decay: Option<Control<Seconds>>,
    designed: DesignedValues<3>,
}

impl<F: Float> Pluck<F> {
    fn controls(&self, [frequency, decay, high]: [f64; 3]) -> KarplusStrongControls {
        let high = self.high_decay.is_some().then_some(high);
        KarplusStrongControls {
            frequency: Hz::new(frequency),
            decay: Some(Seconds::new(decay)),
            loss: string_loss(self.loss, high, frequency, decay, self.rate),
            dynamics: self.dynamics,
            inharmonicity: self.inharmonicity,
        }
    }

    fn values(&self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) -> [f64; 3] {
        match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.decay.value_at(inputs, frame),
                self.high_decay
                    .as_ref()
                    .map_or(0.0, |high| high.value_at(inputs, frame)),
            ],
            None => [
                self.frequency.value(),
                self.decay.value(),
                self.high_decay.as_ref().map_or(0.0, Control::value),
            ],
        }
    }
}

impl<F: Float> Resonator<F> for Pluck<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.decay.is_silent(inputs)
            && self
                .high_decay
                .as_ref()
                .is_none_or(|high| high.is_silent(inputs))
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = self.values(at);
        if self.designed.update(values) {
            let controls = self.controls(values);
            // With no inputs to read, the node is being added: there is nothing to glide from.
            match at {
                Some(_) => self.string.retarget_in(&controls, Samples::new(GRID)),
                None => self.string.retarget(&controls),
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
