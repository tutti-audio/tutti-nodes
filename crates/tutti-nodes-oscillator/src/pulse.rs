//! The pulse oscillator node.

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
use tutti_units::{Amplitude, Hz, Normalized, SampleRate};

/// The cells an app writes to move a [`PulseOscillator`]; clones share the cells.
///
/// The frequency is the dsp oscillator's to limit: a frequency below zero, NaN or infinite stops
/// the phase, and one above Nyquist plays at Nyquist.
#[derive(Clone, Debug, Controls)]
pub struct PulseControls {
    /// The frequency. A control input moves it in octaves, at every frame.
    pub frequency: Param<Hz>,
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and the
    /// result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// The width, the fraction of the cycle the wave is high: 0 (a constant at minus the
    /// amplitude) to 1 (a constant at it), 0.5 a square. A control input adds to it, at every frame,
    /// which is pulse-width modulation.
    pub width: Param<Normalized>,
}

/// A band-limited pulse wave of a variable width, over tutti-dsp-oscillator's `PulseOscillator`:
/// high for the first `width` of a cycle and low for the rest, both edges corrected with PolyBLEP.
/// The mean over a cycle is `(2 width - 1)` times the amplitude.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the frequency control input, mono, an offset in octaves;
/// 2. audio input 1: the amplitude control input, mono, an offset in decibels;
/// 3. audio input 2: the width control input, mono, added to the width;
/// 4. audio output 0: the wave, mono.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// All three are read at every frame; while their inputs read silence, once per block. Nothing
/// smooths the width: a cell written between two blocks moves the falling edge at the next frame.
///
/// # Latency, phase and silence
///
/// There is no latency. The phase is 0 at the node's first call and counts the frames the node has
/// sounded since, as [`Oscillator`](crate::Oscillator)'s does. An amplitude of exactly zero with a
/// silent amplitude control input writes `+0.0`, marks the output silent, leaves the phase where it
/// was and reports idle; at any other amplitude the node never reports.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::PulseOscillator;
/// use tutti_units::{Amplitude, Hz, Normalized};
///
/// let (mut pulse, controls) = PulseOscillator::<f32>::new(
///     Hz::new(440.0),
///     Amplitude::new(0.5).unwrap(),
///     Normalized::clamped(0.25),
/// );
/// controls.width.store(Normalized::clamped(0.1));
/// let (declaration, _processor) = prepare_alone(&mut pulse, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct PulseOscillator<F> {
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    width: Param<Normalized>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> PulseOscillator<F> {
    /// A pulse oscillator at `frequency`, `amplitude` and `width`, and the cells that move them.
    #[must_use]
    pub fn new(frequency: Hz, amplitude: Amplitude, width: Normalized) -> (Self, PulseControls) {
        let controls = PulseControls {
            frequency: Param::new(frequency),
            amplitude: Param::new(amplitude),
            width: Param::new(width),
        };
        let node = Self {
            frequency: controls.frequency.clone(),
            amplitude: controls.amplitude.clone(),
            width: controls.width.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for PulseOscillator<F> {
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
        let width = Control::declare(
            &mut ports,
            self.width.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = PulseProcessor {
            wave: dsp::PulseOscillator::new(),
            rate: cx.config().sample_rate(),
            frequency,
            amplitude,
            width,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct PulseProcessor {
    wave: dsp::PulseOscillator,
    rate: SampleRate,
    frequency: Control<Hz>,
    amplitude: Control<Amplitude>,
    width: Control<Normalized>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for PulseProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let off;
        {
            let (inputs, mut outputs) = io.audio();
            let steady = self.frequency.is_silent(&inputs)
                && self.amplitude.is_silent(&inputs)
                && self.width.is_silent(&inputs);
            off = self.amplitude.is_silent(&inputs) && self.amplitude.value() == 0.0;
            let mut out = outputs.get_mut(self.out);
            let samples = out.plane_mut(0);
            if off {
                samples.fill(F::ZERO);
                // Read so that a write wakes the node once, though nothing here uses them.
                let _ = (self.frequency.value(), self.width.value());
            } else if steady {
                let step =
                    dsp::OscillatorStep::<F>::new(Hz::new(self.frequency.value()), self.rate);
                let width = Normalized::clamped(self.width.value());
                let gain = F::from_design(self.amplitude.value());
                for sample in samples {
                    *sample = self.wave.tick(step, width) * gain;
                }
            } else {
                for (frame, sample) in samples.iter_mut().enumerate() {
                    let hz = self.frequency.value_at(&inputs, frame);
                    let step = dsp::OscillatorStep::<F>::new(Hz::new(hz), self.rate);
                    let width = Normalized::clamped(self.width.value_at(&inputs, frame));
                    let gain = F::from_design(self.amplitude.value_at(&inputs, frame));
                    *sample = self.wave.tick(step, width) * gain;
                }
            }
        }
        if off {
            io.silence_audio_output(self.out);
            io.report_idle();
        }
    }
}
