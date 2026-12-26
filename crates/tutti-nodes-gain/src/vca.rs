//! The amplifier a signal controls: the node that multiplies two signals.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};

/// Multiplies one signal by another: an amplifier whose volume a signal controls.
///
/// This is how a synthesizer shapes a note. An envelope (a volume curve) goes into the gain input,
/// and opens and closes the sound. The name is that of the analog part, a *voltage-controlled
/// amplifier*.
///
/// The gain is a plain factor, one for each sample. It is not limited: above 1 is louder, and below
/// 0 turns the wave upside down. Nothing smooths it, since it is a signal already. There is no
/// knob: with nothing wired to the gain input, the output is silent.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the gain, mono: a factor for each sample |
/// | audio output 0 | the product, with the signal's channels |
///
/// # Latency, tail and idle
///
/// The node has no latency, no tail and no state. It rests while either input is silent.
///
/// A NaN or an infinity on an input reaches the output in the same sample, and is not kept.
///
/// # Examples
///
/// Shape a signal with a falling curve, here by running the node alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_gain::Vca;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let mut vca = Vca::<f32>::new(ChannelMap::MONO);
///
/// let mut rig = NodeRig::prepare(&mut vca, RenderConfig::default())?;
/// let [signal, gain] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.5);
/// rig.audio_input_mut(gain).plane_mut(0)[..4].copy_from_slice(&[1.0, 0.5, 0.25, 0.0]);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(4), start)?;
///
/// assert_eq!(rig.audio_output(out).plane(0), [0.5, 0.25, 0.125, 0.0]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Vca<F> {
    map: ChannelMap,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vca<F> {
    /// Creates an amplifier for a signal with the channels of `map`.
    ///
    /// See [`Vca`] for an example.
    #[must_use]
    pub const fn new(map: ChannelMap) -> Self {
        Self {
            map,
            float: PhantomData,
        }
    }
}

impl<F: Float> Node<F> for Vca<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let gain = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(self.map);
        Ok((ports, Box::new(VcaProcessor { signal, gain, out })))
    }
}

struct VcaProcessor {
    signal: AudioInput,
    gain: AudioInput,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for VcaProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let silent;
        {
            let (inputs, mut outputs) = io.audio();
            silent = inputs.is_silent(self.signal) || inputs.is_silent(self.gain);
            let signal = inputs.get(self.signal);
            let gain = inputs.get(self.gain);
            let gain = gain.plane(0);
            let mut out = outputs.get_mut(self.out);
            for channel in 0..out.channels().count() {
                let sink = out.plane_mut(channel);
                match signal.get_plane(channel) {
                    Some(source) if !silent => {
                        for ((y, &x), &g) in sink.iter_mut().zip(source).zip(gain) {
                            *y = x * g;
                        }
                    }
                    _ => sink.fill(F::ZERO),
                }
            }
        }
        if silent {
            io.silence_audio_output(self.out);
            io.report_idle();
        }
    }
}
