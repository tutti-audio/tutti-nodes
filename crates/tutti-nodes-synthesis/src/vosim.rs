//! The VOSIM oscillator.

use crate::source::{Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{PulseCount, VosimControls as Design};
use tutti_graph_controls::{Control, DesignedValues, LinearLaw, OctaveLaw, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Normalized};

/// The knobs of a [`Vosim`] node.
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct VosimControls {
    /// The pitch, in hertz: how often a new train of pulses starts.
    ///
    /// It is kept from 1 Hz to half the sample rate. A control input moves it in octaves, at every
    /// sample.
    pub fundamental: Param<Hz>,
    /// The *formant*, a strong band of frequencies that gives the tone its vowel.
    ///
    /// Each pulse lasts `1 / formant` seconds. It is kept from 1 Hz to 0.499 of the sample rate. A
    /// control input moves it in octaves.
    pub formant: Param<Hz>,
    /// Each pulse's height as a share of the one before, from 0 to 1. A control input adds to it.
    pub decay: Param<Normalized>,
    /// The height of the first pulse. A control input adds decibels, at every sample.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

/// A vowel-like tone made of short bursts, by the method called *VOSIM*.
///
/// In each cycle of the pitch a few pulses follow each other, each a squared sine and a little
/// lower than the one before. How short they are sets the formant. The pulses are all positive, so
/// the output is not centred on zero.
///
/// It starts with a decay of 0.8 and an amplitude of 1.
///
/// # Examples
///
/// Four pulses at a formant of 700 Hz take 274 samples of the 436 in a cycle of 110 Hz. The rest is
/// silence:
///
/// ```
/// use tutti_nodes_synthesis::{PulseCount, Vosim};
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let pulses = PulseCount::new(4).unwrap();
/// let (mut voice, _knobs) = Vosim::<f32>::new(pulses, Hz::new(110.0), Hz::new(700.0));
///
/// let mut rig = NodeRig::prepare(&mut voice, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(436), start)?;
///
/// let wave = rig.audio_output(out).plane(0);
/// assert!(wave.iter().all(|&x| x >= 0.0));
/// let peak = wave.iter().fold(0.0f32, |p, &x| p.max(x));
/// assert!((peak - 1.0).abs() < 0.01); // the first pulse
/// assert_eq!(wave[350], 0.0); // after the fourth
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the fundamental control input, mono: octaves |
/// | audio input 1 | the formant control input, mono: octaves |
/// | audio input 2 | the decay control input, mono: added |
/// | audio input 3 | the amplitude control input, mono: decibels |
/// | audio output 0 | the pulses, mono |
///
/// The fundamental and amplitude are read at every sample, the formant and decay every
/// [`GRID`](crate::GRID) samples.
///
/// # Latency, tail and idle
///
/// There is no latency. The node never rests.
#[derive(Debug)]
pub struct Vosim<F> {
    pulses: PulseCount,
    cells: VosimControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vosim<F> {
    /// Creates a node with `pulses` pulses a cycle, and the knobs that move it.
    ///
    /// See [`Vosim`] for an example.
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
            OctaveLaw,
            Hz::new((rate.get() / 2.0).min(1.0))..=Hz::new(rate.get() / 2.0),
        );
        let formant = Control::declare(
            &mut ports,
            self.cells.formant.clone(),
            OctaveLaw,
            Hz::new((0.499 * rate.get()).min(1.0))..=Hz::new(0.499 * rate.get()),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            LinearLaw,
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
