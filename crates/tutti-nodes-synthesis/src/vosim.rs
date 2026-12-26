//! The VOSIM oscillator.

use crate::source::{Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{PulseCount, VosimControls as Design};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Normalized};

/// The cells an app writes to move a [`Vosim`]; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct VosimControls {
    /// The pitch: the rate of the pulse trains, clamped to 1 Hz up to half the sample rate. A
    /// control input adds octaves to it, at every frame.
    pub fundamental: Param<Hz>,
    /// The formant: the reciprocal of a pulse's width, clamped to 1 Hz up to 0.499 of the sample
    /// rate. A control input adds octaves to it.
    pub formant: Param<Hz>,
    /// Each pulse's height as a share of the one before. A control input adds to it.
    pub decay: Param<Normalized>,
    /// The height of the first pulse. A control input adds decibels to it, at every frame.
    pub amplitude: Param<Amplitude>,
}

/// VOSIM, over tutti-dsp-synthesis' `Vosim`: each period of the pitch, a train of squared-sine
/// pulses whose width places a formant. The pulses are positive, so the output has a DC part.
///
/// # Ports
///
/// 1. audio inputs 0 to 3: the control inputs of the fundamental (octaves), the formant (octaves),
///    the decay and the amplitude (decibels), mono;
/// 2. audio output 0: the pulses, mono.
///
/// The formant and decay are read on the [`GRID`](crate::GRID), the fundamental and amplitude at
/// every frame.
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
/// use tutti_nodes_synthesis::{PulseCount, Vosim};
/// use tutti_units::Hz;
///
/// let pulses = PulseCount::new(4).unwrap();
/// let (mut voice, _controls) = Vosim::<f32>::new(pulses, Hz::new(110.0), Hz::new(700.0));
/// let (declaration, _processor) = prepare_alone(&mut voice, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Vosim<F> {
    pulses: PulseCount,
    cells: VosimControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vosim<F> {
    /// Trains of `pulses` pulses at `fundamental`, with their formant at `formant`, and the cells
    /// that move them: a decay of 0.8 and an amplitude of 1.
    #[must_use]
    pub fn new(pulses: PulseCount, fundamental: Hz, formant: Hz) -> (Self, VosimControls) {
        let controls = VosimControls {
            fundamental: Param::new(fundamental),
            formant: Param::new(formant),
            decay: Param::new(Normalized::clamped(0.8)),
            amplitude: Param::new(Amplitude::UNITY),
        };
        let node = Self {
            pulses,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Vosim<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let fundamental = Control::declare(
            &mut ports,
            self.cells.fundamental.clone(),
            Offset::Octaves,
            Hz::new(1.0)..=Hz::new(rate.get() / 2.0),
        );
        let formant = Control::declare(
            &mut ports,
            self.cells.formant.clone(),
            Offset::Octaves,
            Hz::new(1.0)..=Hz::new(0.499 * rate.get()),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let amplitude = amplitude_control(&mut ports, &self.cells.amplitude);
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [formant.value(), decay.value()];
        let processor = SourceProcessor::new(
            Train {
                vosim: dsp::Vosim::new(rate, &design(self.pulses, values)),
                pulses: self.pulses,
                fundamental,
                formant,
                decay,
                amplitude,
                designed: DesignedValues::new(values),
            },
            out,
        );
        Ok(ports.finish(processor))
    }
}

fn design(pulses: PulseCount, [formant, decay]: [f64; 2]) -> Design {
    Design {
        formant: Hz::new(formant),
        pulses,
        decay: Normalized::clamped(decay),
    }
}

struct Train {
    vosim: dsp::Vosim,
    pulses: PulseCount,
    fundamental: Control<Hz>,
    formant: Control<Hz>,
    decay: Control<Normalized>,
    amplitude: Control<Amplitude>,
    designed: DesignedValues<2>,
}

impl<F: Float> Generator<F> for Train {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, _at_once: bool) {
        let values = [
            self.formant.value_at(inputs, frame),
            self.decay.value_at(inputs, frame),
        ];
        if self.designed.update(values) {
            self.vosim.retarget(&design(self.pulses, values));
        }
    }

    fn render(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        mut out: PlanesMut<'_, F>,
    ) {
        for (frame, sample) in range.zip(out.plane_mut(0)) {
            let fundamental = Hz::new(self.fundamental.value_at(inputs, frame));
            let amplitude = F::from_design(self.amplitude.value_at(inputs, frame));
            *sample = self.vosim.tick::<F>(fundamental) * amplitude;
        }
    }
}
