//! The pick-position comb.

use crate::runner::{Resonator, Runner, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::LowestPitch;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::Param;
use tutti_units::{Hz, Normalized, Tail};

/// The cells an app writes to move a [`PickComb`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct PickCombControls {
    /// The string's pitch, clamped to the node's lowest up to half the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// Where the string is plucked, a fraction of its length. A control input adds to it.
    pub position: Param<Normalized>,
}

/// The comb of a pluck's position, over tutti-dsp-waveguide's `PickComb`: `y[n] = x[n] - x[n - m]`,
/// `m` the position's share of the pitch's period in whole frames, at least 1. In front of a
/// string it notches the harmonics that have a node where the string is plucked.
///
/// # Ports
///
/// 1. audio input 0: the excitation, mono;
/// 2. audio input 1: the control input of the frequency, mono, in octaves;
/// 3. audio input 2: the control input of the position, mono;
/// 4. audio output 0: the combed excitation, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and the delay moves at once.
///
/// # Latency, tail and idle
///
/// The delay `m` is the comb itself, not latency: the node reports none. Its tail is `m` frames,
/// after which it reports idle and clears its line. A NaN or an infinity in the input is passed on
/// and the line is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::PickComb;
/// use tutti_units::{Hz, Normalized};
///
/// let (mut pick, controls) = PickComb::<f32>::new(Normalized::new(0.2).unwrap(), Hz::new(110.0));
/// controls.position.store(Normalized::new(0.5).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut pick, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct PickComb<F> {
    lowest: LowestPitch,
    cells: PickCombControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> PickComb<F> {
    /// A comb for a pluck at `position` of a string of `frequency`, and the cells that move it.
    /// The lowest pitch is [`LowestPitch::DEFAULT`].
    #[must_use]
    pub fn new(position: Normalized, frequency: Hz) -> (Self, PickCombControls) {
        let controls = PickCombControls {
            frequency: Param::new(frequency),
            position: Param::new(position),
        };
        let node = Self {
            lowest: LowestPitch::DEFAULT,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The comb with room for strings down to `lowest`.
    #[must_use]
    pub const fn with_lowest(mut self, lowest: LowestPitch) -> Self {
        self.lowest = lowest;
        self
    }
}

impl<F: Float> Node<F> for PickComb<F> {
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
            self.lowest.get()..=Hz::new(rate.get() / 2.0),
        );
        let position = Control::declare(
            &mut ports,
            self.cells.position.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [frequency.value(), position.value()];
        let mut comb = Comb {
            comb: dsp::PickComb::new(self.lowest, rate),
            frequency,
            position,
            designed: DesignedValues::new(values),
        };
        comb.retarget(values);
        Ok(ports.finish(Runner::new(comb, signal, out, cx.config())))
    }
}

struct Comb<F> {
    comb: dsp::PickComb<F>,
    frequency: Control<Hz>,
    position: Control<Normalized>,
    designed: DesignedValues<2>,
}

impl<F: Float> Comb<F> {
    fn retarget(&mut self, [frequency, position]: [f64; 2]) {
        self.comb
            .retarget(Normalized::clamped(position), Hz::new(frequency));
    }
}

impl<F: Float> Resonator<F> for Comb<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs) && self.position.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.position.value_at(inputs, frame),
            ],
            None => [self.frequency.value(), self.position.value()],
        };
        if self.designed.update(values) {
            self.retarget(values);
        }
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| self.comb.process(signal))
    }

    fn tail(&self) -> Tail {
        Tail::Finite(self.comb.delay())
    }

    fn reset(&mut self) {
        self.comb.reset();
    }
}
