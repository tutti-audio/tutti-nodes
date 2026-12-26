//! The oscillator node.

use crate::source::amplitude_control;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator as dsp;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, SampleRate};

/// The cells an app writes to move an [`Oscillator`]; clones share the cells.
///
/// The frequency is the dsp oscillator's to limit: a frequency below zero, NaN or infinite stops
/// the phase, and one above Nyquist plays at Nyquist.
#[derive(Clone, Debug, Controls)]
pub struct OscillatorControls {
    /// The frequency. A control input moves it in octaves, at every frame.
    pub frequency: Param<Hz>,
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and
    /// the result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

/// A band-limited oscillator over tutti-dsp-oscillator, of a wave chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the frequency control input, mono, an offset in octaves;
/// 2. audio input 1: the amplitude control input, mono, an offset in decibels;
/// 3. audio output 0: the wave, mono.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// Both control inputs are read at every frame, so a frequency control input at audio rate is
/// frequency modulation: a +1 on it plays an octave above the cell. While both read silence the
/// frequency and the amplitude are read once per block. No design is made from them, so the node
/// has no grid and no record of what it was last aimed at.
///
/// # Phase
///
/// The phase is 0 at the node's first call and counts the frames the node has sounded since. It is
/// not read from the frames of the graph's outputs, so what a node plays depends on when it was
/// added.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent amplitude control input writes `+0.0` to the whole block, marks
/// the output silent for the renderer and leaves the phase where it was. The node then reports idle,
/// and the renderer skips it until a control input has sound or one of its cells is written. At any
/// other amplitude it never reports.
///
/// # Example
///
/// ```
/// use tutti_dsp_oscillator::OscillatorWave;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::Oscillator;
/// use tutti_units::{Amplitude, Hz};
///
/// let (mut oscillator, controls) =
///     Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::new(0.5).unwrap());
/// controls.frequency.store(Hz::new(880.0));
/// let (declaration, _processor) = prepare_alone(&mut oscillator, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Oscillator<F> {
    wave: dsp::OscillatorWave,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Oscillator<F> {
    /// An oscillator of `wave` at `frequency` and `amplitude`, and the cells that move them.
    #[must_use]
    pub fn new(
        wave: dsp::OscillatorWave,
        frequency: Hz,
        amplitude: Amplitude,
    ) -> (Self, OscillatorControls) {
        let controls = OscillatorControls {
            frequency: Param::new(frequency),
            amplitude: Param::new(amplitude),
        };
        let node = Self {
            wave,
            frequency: controls.frequency.clone(),
            amplitude: controls.amplitude.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Oscillator<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let frequency = Control::declare(
            &mut ports,
            self.frequency.clone(),
            Offset::Octaves,
            Hz::new(f64::NEG_INFINITY)..=Hz::new(f64::INFINITY),
        );
        let amplitude = amplitude_control(&mut ports, self.amplitude.clone());
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = PitchedProcessor {
            wave: dsp::Oscillator::new(self.wave),
            rate: cx.config().sample_rate(),
            frequency,
            amplitude,
            out,
        };
        Ok(ports.finish(processor))
    }
}

/// A wave that plays one sample for the step of the frequency it is given.
pub(crate) trait Tone: Send + 'static {
    /// The next sample, and the phase moved on by `step`.
    fn tick<F: Float>(&mut self, step: dsp::OscillatorStep<F>) -> F;
}

impl Tone for dsp::Oscillator {
    fn tick<F: Float>(&mut self, step: dsp::OscillatorStep<F>) -> F {
        dsp::Oscillator::tick(self, step)
    }
}

/// The processor of a node whose output is a [`Tone`] at a frequency and an amplitude.
pub(crate) struct PitchedProcessor<W> {
    pub(crate) wave: W,
    pub(crate) rate: SampleRate,
    pub(crate) frequency: Control<Hz>,
    pub(crate) amplitude: Control<Amplitude>,
    pub(crate) out: AudioOutput,
}

impl<F: Float, W: Tone> Processor<F> for PitchedProcessor<W> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let off;
        {
            let (inputs, mut outputs) = io.audio();
            let steady = self.frequency.is_silent(&inputs) && self.amplitude.is_silent(&inputs);
            off = self.amplitude.is_silent(&inputs) && self.amplitude.value() == 0.0;
            let mut out = outputs.get_mut(self.out);
            let samples = out.plane_mut(0);
            if off {
                samples.fill(F::ZERO);
                // Read so that a write wakes the node once, though nothing here uses it.
                let _ = self.frequency.value();
            } else if steady {
                let step =
                    dsp::OscillatorStep::<F>::new(Hz::new(self.frequency.value()), self.rate);
                let gain = F::from_design(self.amplitude.value());
                for sample in samples {
                    *sample = self.wave.tick(step) * gain;
                }
            } else {
                for (frame, sample) in samples.iter_mut().enumerate() {
                    let hz = self.frequency.value_at(&inputs, frame);
                    let gain = self.amplitude.value_at(&inputs, frame);
                    let step = dsp::OscillatorStep::<F>::new(Hz::new(hz), self.rate);
                    *sample = self.wave.tick(step) * F::from_design(gain);
                }
            }
        }
        if off {
            io.silence_audio_output(self.out);
            io.report_idle();
        }
    }
}
