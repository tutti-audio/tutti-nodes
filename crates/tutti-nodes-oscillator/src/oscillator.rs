//! The oscillator node.

use crate::source::amplitude_control;
use core::marker::PhantomData;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_oscillator as dsp;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Amplitude, Hz, SampleRate};

/// The knobs of an [`Oscillator`].
///
/// Keep them when the node goes into the graph. Clones are the same knobs, so any thread can have
/// them.
#[derive(Clone, Debug, Controls)]
pub struct OscillatorControls {
    /// The pitch, in hertz. A control input moves it in octaves.
    ///
    /// Zero, a negative value, NaN or infinity stops the wave where it is. Above half the sample
    /// rate (the highest frequency that can be played) it plays at that limit.
    pub frequency: Param<Hz>,
    /// The height of the wave as a plain factor: 1.0 reaches -1 and 1. A control input moves it in
    /// decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

/// A tone: a sine, saw, square or triangle wave.
///
/// Choose the wave when you make the node. The frequency and the amplitude can move while it plays.
/// The saw, square and triangle are *band-limited*: their sharp corners are rounded so that they do
/// not add wrong pitches. A saw or square can then go a little past its amplitude next to a corner.
///
/// A saw or square can be rounded in another way, with a table you build:
/// [`with_min_blep`](Self::with_min_blep).
///
/// # Examples
///
/// A 12 kHz sine has four samples a cycle at 48 kHz. Here the node runs alone, without a graph:
///
/// ```
/// use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
/// use tutti_units::{Amplitude, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let half = Amplitude::new(0.5).unwrap();
/// let (mut tone, _knobs) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(12_000.0), half);
///
/// let mut rig = NodeRig::prepare(&mut tone, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(4), start)?;
///
/// let wave = rig.audio_output(out).plane(0);
/// for (sample, expected) in wave.iter().zip([0.0, 0.5, 0.0, -0.5]) {
///     assert!((sample - expected).abs() < 1e-6);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one in a graph, with a second oscillator moving its pitch.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the frequency control input, mono: octaves |
/// | audio input 1 | the amplitude control input, mono: decibels |
/// | audio output 0 | the wave, mono |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. It rests at an amplitude of zero, as
/// [every source does](crate#latency-and-silence).
///
/// # Phase
///
/// The *phase* is where in its cycle the wave is. It is 0 the first time the node runs, so what you
/// hear depends on when the node was added. A new frequency carries on from the same phase, without
/// a click.
#[derive(Debug)]
pub struct Oscillator<F> {
    wave: Smoothed,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    float: PhantomData<fn() -> F>,
}

/// A wave and how its corners are rounded.
#[derive(Debug)]
enum Smoothed {
    /// By a short polynomial at each corner.
    Polynomial(dsp::OscillatorWave),
    /// By a stored step at each jump.
    Table(dsp::MinBlepWave, Arc<dsp::MinBlepTable>),
}

impl<F: Float> Oscillator<F> {
    /// Creates an oscillator and the knobs that move it.
    ///
    /// # Examples
    ///
    /// A new frequency is stored in the knobs, from any thread:
    ///
    /// ```
    /// use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
    /// use tutti_units::{Amplitude, Hz};
    ///
    /// let (_node, knobs) =
    ///     Oscillator::<f32>::new(OscillatorWave::Saw, Hz::new(440.0), Amplitude::UNITY);
    /// knobs.frequency.store(Hz::new(880.0)); // one octave up
    /// assert_eq!(knobs.frequency.load(), Hz::new(880.0));
    /// ```
    #[must_use]
    pub fn new(
        wave: dsp::OscillatorWave,
        frequency: Hz,
        amplitude: Amplitude,
    ) -> (Self, OscillatorControls) {
        Self::smoothed(Smoothed::Polynomial(wave), frequency, amplitude)
    }

    /// Creates a saw or square whose jumps are smoothed with `table`, and the knobs that move it.
    ///
    /// A *minBLEP* table is a stored smooth step. The node uses it to round each jump of the wave,
    /// so that the jump does not add wrong pitches. Away from a jump the wave is the exact saw or
    /// square. For most uses [`new`](Self::new) is enough and needs no table.
    ///
    /// Build the table once, while setting up, and share it in an [`Arc`].
    /// `design_min_blep_table` (feature `min-blep-design`) designs one.
    /// [`MinBlepTable::new`](dsp::MinBlepTable::new) takes a step of your own.
    ///
    /// Such a node has no latency either: nothing of a correction comes before its jump. A
    /// frequency control input may move at audio speed; each jump is placed using the frequency of
    /// the sample before it. A correction still pending when the node rests waits with the wave.
    ///
    /// # Examples
    ///
    /// A tiny table of three points. A saw at a quarter of the sample rate rises from -1:
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use std::sync::Arc;
    /// use tutti_nodes_oscillator::{MinBlepTable, MinBlepWave, Oscillator};
    /// use tutti_units::{Amplitude, Hz};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    ///
    /// let table = Arc::new(MinBlepTable::new(&[0.0, 0.5, 1.0], NonZeroUsize::MIN)?);
    /// let (mut saw, _knobs) = Oscillator::<f32>::with_min_blep(
    ///     MinBlepWave::Saw,
    ///     table,
    ///     Hz::new(12_000.0),
    ///     Amplitude::UNITY,
    /// );
    ///
    /// let mut rig = NodeRig::prepare(&mut saw, RenderConfig::default())?;
    /// let [out] = rig.declaration().audio_outputs().indices()?;
    /// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(4), start)?;
    ///
    /// assert_eq!(rig.audio_output(out).plane(0), [-1.0, -0.5, 0.0, 0.5]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_min_blep(
        wave: dsp::MinBlepWave,
        table: Arc<dsp::MinBlepTable>,
        frequency: Hz,
        amplitude: Amplitude,
    ) -> (Self, OscillatorControls) {
        Self::smoothed(Smoothed::Table(wave, table), frequency, amplitude)
    }

    fn smoothed(wave: Smoothed, frequency: Hz, amplitude: Amplitude) -> (Self, OscillatorControls) {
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
        let rate = cx.config().sample_rate();
        Ok(match &self.wave {
            Smoothed::Polynomial(wave) => ports.finish(PitchedProcessor {
                wave: dsp::Oscillator::new(*wave),
                rate,
                frequency,
                amplitude,
                out,
            }),
            Smoothed::Table(wave, table) => ports.finish(PitchedProcessor {
                wave: dsp::MinBlepOscillator::new(*wave, Arc::clone(table)),
                rate,
                frequency,
                amplitude,
                out,
            }),
        })
    }
}

/// A wave that plays one sample for the step of the frequency it is given.
trait Tone: Send + 'static {
    /// The next sample, and the phase moved on by `step`.
    fn tick<F: Float>(&mut self, step: dsp::OscillatorStep<F>) -> F;
}

impl Tone for dsp::MinBlepOscillator {
    fn tick<F: Float>(&mut self, step: dsp::OscillatorStep<F>) -> F {
        dsp::MinBlepOscillator::tick(self, step)
    }
}

impl Tone for dsp::Oscillator {
    fn tick<F: Float>(&mut self, step: dsp::OscillatorStep<F>) -> F {
        dsp::Oscillator::tick(self, step)
    }
}

/// The processor of a node whose output is a [`Tone`] at a frequency and an amplitude.
struct PitchedProcessor<W> {
    wave: W,
    rate: SampleRate,
    frequency: Control<Hz>,
    amplitude: Control<Amplitude>,
    out: AudioOutput,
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
