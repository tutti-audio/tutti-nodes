//! The brass instrument.

use crate::runner::{Resonator, Runner, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{HighestPitch, LipDamping, LowestPitch, ReflectionPole};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Samples, Tail};

/// The cells an app writes to move a [`Brass`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct BrassControls {
    /// The bore's length, as the fundamental of its harmonic series, clamped to the node's lowest
    /// up to its highest, and to at most an eighth of the sample rate. A control input adds octaves
    /// to it.
    pub frequency: Param<Hz>,
    /// The resonance of the lips, which picks the harmonic of the series that sounds
    /// (`tutti_dsp_waveguide::BrassControls::lip_for` gives it for a note), clamped as the
    /// frequency is. A control input adds octaves to it.
    pub lip: Param<Hz>,
    /// The damping of the lips. A control input adds to it.
    pub damping: Param<LipDamping>,
    /// The pole of the bell's reflection filter: the nearer -0.99 the darker. A control input adds
    /// to it.
    pub reflection: Param<ReflectionPole>,
}

/// A brass instrument, over tutti-dsp-waveguide's `Brass`: a lip reed on a bore, blown by the
/// pressure on its input.
///
/// # Ports
///
/// 1. audio input 0: the mouth pressure, mono;
/// 2. audio inputs 1 to 4: the control inputs of the frequency (octaves), the lips' resonance
///    (octaves), the damping and the reflection pole, mono;
/// 3. audio output 0: what the bell radiates, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and take effect at once. The note is a
/// harmonic of the frequency, the one the lips are set for, and the dsp's `Brass` states how near
/// to it the model sounds.
///
/// # Range and oversampling
///
/// The node is built for a pitch range, [`LowestPitch`] to [`HighestPitch`], and neither end has a
/// default. The dsp takes the smallest factor of 1, 2 or 4 that lets every note up to the highest
/// speak (its table is in the dsp's `Brass`). A highest above an eighth of the sample rate, the
/// highest the model plays, counts as that. [`with_oversampling`](Self::with_oversampling) sets the
/// factor whatever the range.
///
/// # Latency, tail and idle
///
/// The latency is the dsp's: that of the half-bands an oversampled bore comes down through, and
/// none at a factor of 1. The node reports idle once its inputs are silent and either the bore is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR), and the
/// latency after it, have passed, which it clears the bore after. The dsp's figure holds against
/// any lips, so it is longer than the ring-out of most. A NaN or an infinity in the pressure is
/// passed on and the bore is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{Brass, HighestPitch, LowestPitch};
/// use tutti_units::Hz;
///
/// // A B-flat bore with the lips set for its fourth harmonic, at 48 kHz.
/// let lowest = LowestPitch::new(Hz::new(55.0)).unwrap();
/// let highest = HighestPitch::new(Hz::new(1_200.0)).unwrap();
/// let (mut horn, _controls) = Brass::<f32>::new(Hz::new(116.5), lowest, highest);
/// let (declaration, _processor) = prepare_alone(&mut horn, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// assert_eq!(declaration.latency().get().get(), 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Brass<F> {
    lowest: LowestPitch,
    highest: HighestPitch,
    /// `None`: the factor the range asks for.
    oversampling: Option<Option<OversamplingFactor>>,
    cells: BrassControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Brass<F> {
    /// A bore of fundamental `frequency` built for the pitches from `lowest` to `highest`, and the
    /// cells that move it: the lips set for its fourth harmonic, and the dsp's default damping and
    /// bell.
    #[must_use]
    pub fn new(frequency: Hz, lowest: LowestPitch, highest: HighestPitch) -> (Self, BrassControls) {
        let defaults = dsp::BrassControls::DEFAULT;
        let controls = BrassControls {
            frequency: Param::new(frequency),
            lip: Param::new(dsp::BrassControls::lip_for(Hz::new(4.0 * frequency.get()))),
            damping: Param::new(defaults.damping),
            reflection: Param::new(defaults.reflection),
        };
        let node = Self {
            lowest,
            highest,
            oversampling: None,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The instrument with its loop at `factor` times the graph's rate whatever its range asks for
    /// (`None`: at the graph's rate). A factor under the range's own leaves a gap on its highest
    /// notes.
    #[must_use]
    pub const fn with_oversampling(mut self, factor: Option<OversamplingFactor>) -> Self {
        self.oversampling = Some(factor);
        self
    }
}

impl<F: Float> Node<F> for Brass<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let top = Hz::new(
            self.highest
                .get()
                .get()
                .min(rate.get() / 8.0)
                .max(self.lowest.get().get()),
        );
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let mut pitch = |cell: &Param<Hz>| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Octaves,
                self.lowest.get()..=top,
            )
        };
        let frequency = pitch(&self.cells.frequency);
        let lip = pitch(&self.cells.lip);
        let damping = Control::declare(
            &mut ports,
            self.cells.damping.clone(),
            Offset::Linear,
            LipDamping::MIN..=LipDamping::MAX,
        );
        let reflection = Control::declare(
            &mut ports,
            self.cells.reflection.clone(),
            Offset::Linear,
            ReflectionPole::MIN..=ReflectionPole::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            frequency.value(),
            lip.value(),
            damping.value(),
            reflection.value(),
        ];
        let mut bore = Bore {
            brass: match self.oversampling {
                None => dsp::Brass::new(self.lowest, self.highest, rate),
                Some(factor) => {
                    dsp::Brass::with_oversampling(self.lowest, self.highest, rate, factor)
                }
            },
            frequency,
            lip,
            damping,
            reflection,
            designed: DesignedValues::new(values),
        };
        bore.brass.retarget(&controls(values));
        ports.set_latency(bore.brass.latency());
        Ok(ports.finish(Runner::new(bore, signal, out)))
    }
}

fn controls([frequency, lip, damping, reflection]: [f64; 4]) -> dsp::BrassControls {
    dsp::BrassControls {
        frequency: Hz::new(frequency),
        lip: Hz::new(lip),
        damping: LipDamping::clamped(damping),
        reflection: ReflectionPole::clamped(reflection),
    }
}

struct Bore<F: Float> {
    brass: dsp::Brass<F>,
    frequency: Control<Hz>,
    lip: Control<Hz>,
    damping: Control<LipDamping>,
    reflection: Control<ReflectionPole>,
    designed: DesignedValues<4>,
}

impl<F: Float> Resonator<F> for Bore<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.lip.is_silent(inputs)
            && self.damping.is_silent(inputs)
            && self.reflection.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.lip.value_at(inputs, frame),
                self.damping.value_at(inputs, frame),
                self.reflection.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.lip.value(),
                self.damping.value(),
                self.reflection.value(),
            ],
        };
        if self.designed.update(values) {
            self.brass.retarget(&controls(values));
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.brass.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| self.brass.process(signal))
    }

    /// The dsp's tail and the latency after it: the frames of silence in after which nothing more
    /// comes out.
    fn tail(&self) -> Tail {
        self.brass
            .tail(Idle::FLOOR)
            .then(Tail::Finite(self.brass.latency().get()))
    }

    fn is_at_rest(&self) -> bool {
        self.brass.is_at_rest()
    }

    fn reset(&mut self) {
        self.brass.reset();
    }
}
