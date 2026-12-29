//! The pulse oscillator node.

use crate::source::amplitude_control;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator as dsp;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, Normalized, SampleRate};

/// The knobs of a [`PulseOscillator`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct PulseControls {
    /// The pitch, in hertz. A control input moves it in octaves.
    ///
    /// Zero, a negative value, NaN or infinity stops the wave where it is. Above half the sample
    /// rate it plays at that limit.
    pub frequency: Param<Hz>,
    /// The height of the wave as a plain factor. A control input moves it in decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// The part of each cycle the wave is high, from 0 to 1.
    ///
    /// At 0.5 it is a square. At 0 it is a constant at minus the amplitude, and at 1 a constant at
    /// the amplitude. A control input adds to the width, which is called *pulse-width modulation*.
    pub width: Param<Normalized>,
}

/// A square wave whose high part you can widen or narrow.
///
/// The high part is the *width*. Moving it while a note plays gives the thick, moving sound of
/// analogue synthesizers. For a plain square use [`Oscillator`](crate::Oscillator).
///
/// Both edges are band-limited (rounded, by a method called PolyBLEP) so that they do not add wrong
/// pitches. The average over a cycle is `(2 * width - 1)` times the amplitude.
///
/// # Examples
///
/// At 1 kHz a cycle is 48 samples. With a width of 0.25 the first 12 are high:
///
/// ```
/// use tutti_nodes_oscillator::PulseOscillator;
/// use tutti_units::{Amplitude, Hz, Normalized};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let quarter = Normalized::new(0.25).unwrap();
/// let (mut pulse, _knobs) =
///     PulseOscillator::<f32>::new(Hz::new(1_000.0), Amplitude::UNITY, quarter);
///
/// let mut rig = NodeRig::prepare(&mut pulse, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(48), start)?;
///
/// let wave = rig.audio_output(out).plane(0);
/// assert!((wave[6] - 1.0).abs() < 1e-6); // high
/// assert!((wave[30] + 1.0).abs() < 1e-6); // low
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the frequency control input, mono: octaves |
/// | audio input 1 | the amplitude control input, mono: decibels |
/// | audio input 2 | the width control input, mono: added to the width |
/// | audio output 0 | the wave, mono |
///
/// # Moving the width
///
/// Nothing smooths the width. A value stored between two blocks moves the falling edge at once.
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. Its wave starts at the beginning the first time it runs. It
/// rests at an amplitude of zero, as [every source does](crate#latency-and-silence).
#[derive(Debug)]
pub struct PulseOscillator<F> {
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    width: Param<Normalized>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> PulseOscillator<F> {
    /// Creates a pulse oscillator and the knobs that move it.
    ///
    /// See [`PulseOscillator`] for an example.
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
