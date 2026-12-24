//! The clarinet.

use crate::runner::{Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{LowestPitch, ReedClosure, ReedTable, ReflectionPole};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Bipolar, Hz, Samples, Tail};

/// The cells an app writes to move a [`Clarinet`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct ClarinetControls {
    /// The pitch, clamped to the node's lowest up to a sixth of the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// The reed's closure, the embouchure, clamped to -0.99 up to 1. A control input adds to it.
    pub closure: Param<Bipolar>,
    /// The pole of the bore's reflection filter, clamped to -0.99 up to 0: nearer -0.99 is darker.
    /// A control input adds to it.
    pub reflection: Param<Bipolar>,
}

/// A clarinet, over tutti-dsp-waveguide's `Clarinet`: a reed against a cylindrical bore, blown by
/// the pressure on its input.
///
/// # Ports
///
/// 1. audio input 0: the mouth pressure, mono;
/// 2. audio inputs 1 to 3: the control inputs of the frequency (octaves), the closure and the
///    reflection pole, mono;
/// 3. audio output 0: the bore's pressure, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and take effect at once.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once its inputs are silent and either the bore is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) has passed,
/// which it clears the bore after. The dsp's figure holds against any reed, so it is far longer than
/// the ring-out of most: the node usually reports by the bore's rest. Once the input has stopped, what it stores is
/// dropped as soon as it cannot reach the floor (the crate's "What a resonator stores"), which
/// for most inputs is far sooner. A NaN or an infinity in the
/// pressure is passed on and the bore is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::Clarinet;
/// use tutti_units::{Bipolar, Hz};
///
/// let (mut clarinet, controls) = Clarinet::<f32>::new(Hz::new(147.0));
/// controls.closure.store(Bipolar::new(0.4).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut clarinet, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Clarinet<F> {
    lowest: LowestPitch,
    cells: ClarinetControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Clarinet<F> {
    /// A clarinet at `frequency`, and the cells that move it: the dsp's default embouchure and
    /// bore, and [`LowestPitch::DEFAULT`].
    #[must_use]
    pub fn new(frequency: Hz) -> (Self, ClarinetControls) {
        let defaults = dsp::ClarinetControls::DEFAULT;
        // The closure of the dsp's default table, which `from_closure` rebuilds from it.
        let controls = ClarinetControls {
            frequency: Param::new(frequency),
            closure: Param::new(Bipolar::clamped(0.5)),
            reflection: Param::new(Bipolar::clamped(defaults.reflection.get())),
        };
        let node = Self {
            lowest: LowestPitch::DEFAULT,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The clarinet with room for pitches down to `lowest`.
    #[must_use]
    pub const fn with_lowest(mut self, lowest: LowestPitch) -> Self {
        self.lowest = lowest;
        self
    }
}

impl<F: Float> Node<F> for Clarinet<F> {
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
        let closure = Control::declare(
            &mut ports,
            self.cells.closure.clone(),
            Offset::Linear,
            Bipolar::clamped(-0.99)..=Bipolar::clamped(1.0),
        );
        let reflection = Control::declare(
            &mut ports,
            self.cells.reflection.clone(),
            Offset::Linear,
            Bipolar::clamped(-0.99)..=Bipolar::clamped(0.0),
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [frequency.value(), closure.value(), reflection.value()];
        let mut bore = Bore {
            clarinet: dsp::Clarinet::new(self.lowest, rate),
            frequency,
            closure,
            reflection,
            designed: DesignedValues::new(values),
        };
        bore.clarinet.retarget(&controls(values));
        Ok(ports.finish(Runner::new(bore, signal, out, cx.config())))
    }
}

fn controls([frequency, closure, reflection]: [f64; 3]) -> dsp::ClarinetControls {
    let defaults = dsp::ClarinetControls::DEFAULT;
    dsp::ClarinetControls {
        frequency: Hz::new(frequency),
        reed: ReedClosure::new(closure).map_or(defaults.reed, ReedTable::from_closure),
        reflection: ReflectionPole::new(reflection).unwrap_or(defaults.reflection),
    }
}

struct Bore<F> {
    clarinet: dsp::Clarinet<F>,
    frequency: Control<Hz>,
    closure: Control<Bipolar>,
    reflection: Control<Bipolar>,
    designed: DesignedValues<3>,
}

impl<F: Float> Resonator<F> for Bore<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.closure.is_silent(inputs)
            && self.reflection.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.closure.value_at(inputs, frame),
                self.reflection.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.closure.value(),
                self.reflection.value(),
            ],
        };
        if self.designed.update(values) {
            self.clarinet.retarget(&controls(values));
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.clarinet.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| self.clarinet.process(signal))
    }

    fn tail(&self) -> Tail {
        self.clarinet.tail(Idle::FLOOR)
    }

    fn holds_nothing(&self) -> bool {
        self.clarinet.tail_now(floor()) == Tail::None
    }

    fn is_at_rest(&self) -> bool {
        self.clarinet.is_at_rest()
    }

    fn reset(&mut self) {
        self.clarinet.reset();
    }
}
