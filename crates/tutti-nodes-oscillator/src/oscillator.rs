//! The oscillator node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_oscillator as dsp;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::Offset;
use tutti_param::Param;
use tutti_units::{Amplitude, Hz, SampleRate};

/// The largest amplitude the node plays, a linear gain of one million (120 dB): a larger amplitude
/// reads as this, so the output of an `f32` graph stays finite.
pub const MAX_AMPLITUDE: f64 = 1.0e6;

/// The cells an app writes to move an [`Oscillator`]; clones share the cells.
///
/// The frequency is the dsp oscillator's to limit: a frequency below zero, NaN or infinite stops
/// the phase, and one above Nyquist plays at Nyquist.
#[derive(Clone, Debug)]
pub struct OscillatorControls {
    /// The frequency. A control input moves it in octaves, at every frame.
    pub frequency: Param<Hz>,
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and
    /// the result is kept at or below [`MAX_AMPLITUDE`].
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
/// frequency and the amplitude are read once per block.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent amplitude control input writes `+0.0` to the whole
/// block, marks the output silent for the renderer and leaves the phase where it was. The node
/// never reports idle: the renderer would skip it and then never see a later write to the
/// amplitude cell, because a cell wakes nothing.
///
/// # Example
///
/// ```
/// use tutti_dsp_oscillator::OscillatorWave;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_oscillator::Oscillator;
/// use tutti_units::{Amplitude, Hz};
///
/// let (mut osc, controls) =
///     Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::new(0.5).unwrap());
/// controls.frequency.store(Hz::new(880.0));
/// let (declaration, _processor) = osc.prepare(&RenderConfig::default())?;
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let declaration = Declaration::builder()
            .audio_input(ChannelMap::MONO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [frequency_in, amplitude_in] = declaration.audio_inputs().indices()?;
        let [out] = declaration.audio_outputs().indices()?;
        let processor = OscillatorProcessor {
            oscillator: dsp::Oscillator::new(self.wave),
            frequency: self.frequency.clone(),
            amplitude: self.amplitude.clone(),
            rate: config.sample_rate(),
            frequency_in,
            amplitude_in,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }
}

struct OscillatorProcessor {
    oscillator: dsp::Oscillator,
    frequency: Param<Hz>,
    amplitude: Param<Amplitude>,
    rate: SampleRate,
    frequency_in: AudioInput,
    amplitude_in: AudioInput,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for OscillatorProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frequency_silent = io.audio_input_is_silent(self.frequency_in);
        let amplitude_silent = io.audio_input_is_silent(self.amplitude_in);
        let frequency = self.frequency.load().get();
        let amplitude = self.amplitude.load().get().min(MAX_AMPLITUDE);
        let off = amplitude_silent && amplitude == 0.0;
        {
            let (inputs, mut outputs) = io.audio();
            let mut out = outputs.get_mut(self.out);
            let samples = out.plane_mut(0);
            if off {
                samples.fill(F::ZERO);
            } else if frequency_silent && amplitude_silent {
                let step = dsp::OscillatorStep::<F>::new(Hz::new(frequency), self.rate);
                let gain = F::from_design(amplitude);
                for sample in samples {
                    *sample = self.oscillator.tick(step) * gain;
                }
            } else {
                let frequency_in = inputs.get(self.frequency_in);
                let amplitude_in = inputs.get(self.amplitude_in);
                let moves = frequency_in.plane(0).iter().zip(amplitude_in.plane(0));
                for (sample, (&octaves, &decibels)) in samples.iter_mut().zip(moves) {
                    let hz = Offset::Octaves.apply(frequency, octaves.into());
                    let gain = Offset::Decibels.apply(amplitude, decibels.into());
                    let step = dsp::OscillatorStep::<F>::new(Hz::new(hz), self.rate);
                    *sample = self.oscillator.tick(step) * F::from_design(gain.min(MAX_AMPLITUDE));
                }
            }
        }
        if off {
            io.silence_audio_output(self.out);
        }
    }
}
