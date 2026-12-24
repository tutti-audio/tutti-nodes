//! The amplifier a signal controls: the node that multiplies two signals.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};

/// A signal times a gain signal, frame by frame: the amplifier of a voice, which an envelope on
/// its gain input opens and shuts.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the gain signal, mono, a linear factor;
/// 3. audio output 0: the signal times the gain, of the signal's map.
///
/// The gain is the signal on input 1 and nothing else: there is no cell, so an unwired gain input
/// reads 0 and the output is silent. It is not limited: a gain above 1 amplifies and a gain below 0
/// inverts. Nothing smooths it, since it is already a signal.
///
/// # Latency, tail and idle
///
/// The latency is none and there is no state. A block in which either input is silent is `+0.0`,
/// marked silent for the renderer, and the node reports idle in it; the renderer skips it while
/// both inputs stay silent. A NaN or an infinity on either input is passed on in its frame and
/// kept nowhere.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_gain::Vca;
///
/// let mut vca = Vca::<f32>::new(ChannelMap::STEREO);
/// let (declaration, _processor) = prepare_alone(&mut vca, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Vca<F> {
    map: ChannelMap,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vca<F> {
    /// An amplifier over `map`.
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
