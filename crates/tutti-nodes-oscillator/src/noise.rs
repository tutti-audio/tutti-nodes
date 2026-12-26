//! The noise node.

use crate::source::{amplitude_control, scaled_by_amplitude};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_noise as dsp;
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::Amplitude;

/// The cell an app writes to move a [`Noise`] node; clones share it.
#[derive(Clone, Debug, Controls)]
pub struct NoiseControls {
    /// The amplitude, a linear gain. A control input moves it in decibels, at every frame, and the
    /// result is kept at or below [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

/// Seeded coloured noise over tutti-dsp-noise, of a colour and a seed chosen when it is built.
///
/// The stream is the dsp's: white is uniform in `[-1, 1)` (a variance of 1/3), pink falls 3 dB an
/// octave, brown 6 dB an octave, blue and violet rise 3 and 6 dB an octave, at the frequencies
/// [`NoiseColour`](crate::NoiseColour) states for 48 kHz (they scale with the sample rate). The same seed gives the same
/// samples, and the samples continue unbroken from one block to the next, however a stretch is cut
/// into blocks. Every prepare of the node starts the stream again at its seed.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the amplitude control input, mono, an offset in decibels;
/// 2. audio output 0: the noise, mono.
///
/// There is no signal input and the node has no latency.
///
/// # Controls
///
/// The amplitude scales the stream. The control input is read at every frame; while it reads
/// silence the amplitude is read once per block.
///
/// # Silence
///
/// An amplitude of exactly zero with a silent control input writes `+0.0` to the whole block, marks
/// the output silent for the renderer and leaves the stream where it was. The node then reports idle,
/// and the renderer skips it until a control input has sound or one of its cells is written. At any
/// other amplitude it never reports.
///
/// # Example
///
/// ```
/// use tutti_dsp_noise::NoiseColour;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_oscillator::Noise;
/// use tutti_units::Amplitude;
///
/// let (mut noise, _controls) =
///     Noise::<f32>::new(NoiseColour::Pink, 7, Amplitude::new(0.5).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut noise, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Noise<F> {
    colour: dsp::NoiseColour,
    seed: u64,
    amplitude: Param<Amplitude>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Noise<F> {
    /// Noise of `colour` from the start of the stream `seed` names, at `amplitude`, and the cell
    /// that moves the amplitude.
    #[must_use]
    pub fn new(colour: dsp::NoiseColour, seed: u64, amplitude: Amplitude) -> (Self, NoiseControls) {
        let controls = NoiseControls {
            amplitude: Param::new(amplitude),
        };
        let node = Self {
            colour,
            seed,
            amplitude: controls.amplitude.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Noise<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let amplitude = amplitude_control(&mut ports, self.amplitude.clone());
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = NoiseProcessor {
            noise: dsp::Noise::new(self.colour, self.seed),
            amplitude,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct NoiseProcessor<F: Float> {
    noise: dsp::Noise<F>,
    amplitude: Control<Amplitude>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for NoiseProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let noise = &mut self.noise;
        scaled_by_amplitude(io, &self.amplitude, self.out, |_, samples| {
            noise.process(samples);
        });
    }
}
