//! The noise node.

use crate::source::{amplitude_control, scaled_by_amplitude};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_noise as dsp;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::Amplitude;

/// The knob of a [`Noise`] node.
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct NoiseControls {
    /// The height of the noise as a plain factor. A control input moves it in decibels.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
}

/// Noise: random sound with no pitch, the hiss of wind, surf and snare drums.
///
/// The *colour* says how the sound is spread over low and high pitches
/// ([`NoiseColour`](crate::NoiseColour)). White is an even hiss, pink and brown are darker, blue
/// and violet brighter.
///
/// The *seed* picks the sequence. The same seed gives the same samples, however the sound is cut
/// into blocks. Give each voice its own seed so that they do not sound alike.
///
/// # Examples
///
/// Two nodes with one seed make the same noise. White noise stays within its amplitude:
///
/// ```
/// use tutti_nodes_oscillator::{Noise, NoiseColour};
/// use tutti_units::Amplitude;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let play = || -> Result<Vec<f32>, Box<dyn std::error::Error>> {
///     let half = Amplitude::new(0.5).unwrap();
///     let (mut noise, _knobs) = Noise::<f32>::new(NoiseColour::White, 7, half);
///     let mut rig = NodeRig::prepare(&mut noise, RenderConfig::default())?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
/// #     let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(256), start)?;
///     Ok(rig.audio_output(out).plane(0).to_vec())
/// };
///
/// let first = play()?;
/// assert_eq!(first, play()?);
/// assert!(first.iter().all(|x| x.abs() <= 0.5));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the amplitude control input, mono: decibels |
/// | audio output 0 | the noise, mono |
///
/// # Latency, tail and idle
///
/// The node has no latency and no tail. Preparing it again, as a graph does when its sample rate
/// changes, starts the sequence over from the seed. It rests at an amplitude of zero, as
/// [every source does](crate#latency-and-silence), and the sequence waits with it.
///
/// # The colours
///
/// White noise is uniform from -1 up to 1, not including 1 (a variance of 1/3), before the
/// amplitude. Pink falls 3 dB and brown 6 dB each octave (doubling of frequency). Blue and violet
/// rise by the same amounts. The frequencies over which they do, stated on
/// [`NoiseColour`](crate::NoiseColour) for 48 kHz, scale with the sample rate.
#[derive(Debug)]
pub struct Noise<F> {
    colour: dsp::NoiseColour,
    seed: u64,
    amplitude: Param<Amplitude>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Noise<F> {
    /// Creates a noise source of `colour`, starting the sequence `seed` picks.
    ///
    /// It returns the node and the knob that moves its amplitude. See [`Noise`] for an example.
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
