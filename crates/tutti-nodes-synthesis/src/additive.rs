//! The additive bank.

use crate::source::{GRID, Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::Partials;
use tutti_graph_controls::{Control, DesignedValues, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Samples};

/// The knobs of an [`Additive`] node.
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct AdditiveControls {
    /// The pitch, in hertz: each partial's ratio is multiplied by it.
    ///
    /// It is kept from 0 to half the sample rate. A control input moves it in octaves.
    pub frequency: Param<Hz>,
    /// The level of the whole sum, as a plain factor. A control input adds decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub level: Param<Amplitude>,
}

/// A tone built by adding sine waves, like the drawbars of an organ.
///
/// Each sine is a *partial*, with its own frequency ratio and height. You choose them with
/// [`Partials`], by hand or from a [`HarmonicSeries`](crate::HarmonicSeries). A partial at or above
/// half the sample rate is left out, so the sum never turns into wrong pitches.
///
/// # Examples
///
/// The first partial of a sawtooth alone is a sine of height `2 / pi`, about 0.637:
///
/// ```
/// use tutti_nodes_synthesis::{Additive, HarmonicSeries, PartialCount, Partials};
/// use tutti_units::{Amplitude, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let one = Partials::harmonics(HarmonicSeries::Sawtooth, PartialCount::new(1).unwrap());
/// let (mut organ, knobs) = Additive::<f32>::new(one, Hz::new(1_000.0));
/// knobs.level.store(Amplitude::clamped(0.5));
///
/// let mut rig = NodeRig::prepare(&mut organ, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(96), start)?; // two cycles
///
/// let peak = rig.audio_output(out).plane(0).iter().fold(0.0f32, |p, x| p.max(x.abs()));
/// // Times the level of 0.5.
/// assert!((peak - 0.318).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the frequency control input, mono: octaves |
/// | audio input 1 | the level control input, mono: decibels |
/// | audio output 0 | the sum, mono |
///
/// The knobs and inputs are read every [`GRID`] samples. The frequency moves at once, and the level
/// glides over as many samples.
///
/// # Latency, tail and idle
///
/// There is no latency. The node never rests.
#[derive(Debug)]
pub struct Additive<F> {
    partials: Partials,
    cells: AdditiveControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Additive<F> {
    /// Creates a node that plays `partials` at `frequency`, and the knobs that move it.
    ///
    /// The level starts at 1. See [`Additive`] for an example.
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
