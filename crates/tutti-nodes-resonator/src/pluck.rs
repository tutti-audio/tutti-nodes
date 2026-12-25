//! The plucked string.

use crate::runner::{GRID, MAX_DECAY, Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide::{
    DecayStretch, DynamicsBandwidth, Inharmonicity, KarplusStrong, KarplusStrongControls,
    LowestPitch, StringLoss,
};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Normalized, Samples, Seconds, Tail};

/// The cells an app writes to move a [`PluckedString`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct PluckedStringControls {
    /// The pitch, clamped to the node's lowest up to a sixth of the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// The time to -60 dB, not counting what the loss filter takes, clamped to 0 up to
    /// [`MAX_DECAY`]; at 0 the string does not ring. A control input adds
    /// seconds to it.
    pub decay: Param<Seconds>,
    /// The decay stretch of the loss filter: 0.5 damps the upper harmonics most, 0 and 1 least.
    /// A control input adds to it.
    pub stretch: Param<Normalized>,
}

/// A plucked string, over tutti-dsp-waveguide's `KarplusStrong`: the excitation enters a loop of
/// one period and comes round with its losses.
///
/// # Ports
///
/// 1. audio input 0: the excitation (a noise burst, an impulse), mono;
/// 2. audio inputs 1 to 3: the control inputs of the frequency (octaves), the decay (seconds) and
///    the stretch, mono;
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
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct PluckedString<F> {
    lowest: LowestPitch,
    dynamics: Option<DynamicsBandwidth>,
    inharmonicity: Inharmonicity,
    cells: PluckedStringControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> PluckedString<F> {
    /// A string of `frequency` that rings for `decay`, and the cells that move it: a stretch of
    /// 0.5, no dynamics filter, no stiffness, and [`LowestPitch::DEFAULT`].
    #[must_use]
    pub fn new(frequency: Hz, decay: Seconds) -> (Self, PluckedStringControls) {
        let controls = PluckedStringControls {
            frequency: Param::new(frequency),
            decay: Param::new(decay),
            stretch: Param::new(Normalized::clamped(0.5)),
        };
        let node = Self {
            lowest: LowestPitch::DEFAULT,
            dynamics: None,
            inharmonicity: Inharmonicity::NONE,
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
        let stretch = Control::declare(
            &mut ports,
            self.cells.stretch.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [frequency.value(), decay.value(), stretch.value()];
        let mut pluck = Pluck {
            string: KarplusStrong::new(self.lowest, rate),
            dynamics: self.dynamics,
            inharmonicity: self.inharmonicity,
            frequency,
            decay,
            stretch,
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
    frequency: Control<Hz>,
    decay: Control<Seconds>,
    stretch: Control<Normalized>,
    designed: DesignedValues<3>,
}

impl<F: Float> Pluck<F> {
    fn controls(&self, [frequency, decay, stretch]: [f64; 3]) -> KarplusStrongControls {
        KarplusStrongControls {
            frequency: Hz::new(frequency),
            decay: Some(Seconds::new(decay)),
            loss: StringLoss::Average(DecayStretch::new(stretch).unwrap_or(DecayStretch::AVERAGE)),
            dynamics: self.dynamics,
            inharmonicity: self.inharmonicity,
        }
    }

    fn values(&self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) -> [f64; 3] {
        match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.decay.value_at(inputs, frame),
                self.stretch.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.decay.value(),
                self.stretch.value(),
            ],
        }
    }
}

impl<F: Float> Resonator<F> for Pluck<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.decay.is_silent(inputs)
            && self.stretch.is_silent(inputs)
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
