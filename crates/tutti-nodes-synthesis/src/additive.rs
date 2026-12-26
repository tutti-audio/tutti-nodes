//! The additive bank.

use crate::source::{GRID, Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::Partials;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Samples};

/// The cells an app writes to move an [`Additive`] bank; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct AdditiveControls {
    /// The frequency the partials' ratios multiply, clamped to 0 up to half the sample rate. A
    /// control input adds octaves to it.
    pub frequency: Param<Hz>,
    /// The level of the sum. A control input adds decibels to it.
    pub level: Param<Amplitude>,
}

/// A sum of sine partials, over tutti-dsp-synthesis' `AdditiveBank`. A partial at or above half
/// the sample rate is left out, so the sum does not alias.
///
/// # Ports
///
/// 1. audio inputs 0 and 1: the control inputs of the frequency (octaves) and the level
///    (decibels), mono;
/// 2. audio output 0: the sum, mono.
///
/// The controls are read on the [`GRID`]: the frequency moves there at once, and the
/// level ramps over the grid's frames.
///
/// # Latency, tail and idle
///
/// The latency is none. The node never reports idle.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_synthesis::{Additive, HarmonicSeries, PartialCount, Partials};
/// use tutti_units::Hz;
///
/// let square = Partials::harmonics(HarmonicSeries::Square, PartialCount::new(8).unwrap());
/// let (mut organ, _controls) = Additive::<f32>::new(square, Hz::new(220.0));
/// let (declaration, _processor) = prepare_alone(&mut organ, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Additive<F> {
    partials: Partials,
    cells: AdditiveControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Additive<F> {
    /// A bank of `partials` at `frequency` and a level of 1, and the cells that move it.
    #[must_use]
    pub fn new(partials: Partials, frequency: Hz) -> (Self, AdditiveControls) {
        let controls = AdditiveControls {
            frequency: Param::new(frequency),
            level: Param::new(Amplitude::UNITY),
        };
        let node = Self {
            partials,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Additive<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let frequency = Control::declare(
            &mut ports,
            self.cells.frequency.clone(),
            Offset::Octaves,
            Hz::ZERO..=Hz::new(rate.get() / 2.0),
        );
        let level = amplitude_control(&mut ports, &self.cells.level);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = SourceProcessor::new(
            Bank {
                bank: dsp::AdditiveBank::new(self.partials.clone(), rate, Samples::new(GRID)),
                frequency,
                level,
                designed: DesignedValues::new([f64::NAN; 2]),
            },
            out,
        );
        Ok(ports.finish(processor))
    }
}

struct Bank<F: Float> {
    bank: dsp::AdditiveBank<F>,
    frequency: Control<Hz>,
    level: Control<Amplitude>,
    designed: DesignedValues<2>,
}

impl<F: Float> Generator<F> for Bank<F> {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, at_once: bool) {
        let values = [
            self.frequency.value_at(inputs, frame),
            self.level.value_at(inputs, frame),
        ];
        if self.designed.update(values) {
            self.bank.retarget(&dsp::AdditiveControls {
                frequency: Hz::new(values[0]),
                level: Amplitude::clamped(values[1]),
            });
        }
        if at_once {
            self.bank.jump_to_target();
        }
    }

    fn render(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        mut out: PlanesMut<'_, F>,
    ) {
        self.bank.process(out.plane_mut(0));
    }
}
