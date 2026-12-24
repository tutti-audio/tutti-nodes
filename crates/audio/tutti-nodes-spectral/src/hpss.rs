//! The harmonic/percussive separation node.

use crate::geometry::cola;
use crate::stream::{Engine, Streamed, ring};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{self as dsp, HpssConfig, Part};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_node::{Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_units::SampleRate;

/// The harmonic/percussive separation of a signal over two processors of
/// `tutti_dsp_spectral_mask::Hpss`, one for each part: what is steady along time on the harmonic
/// output, what is broad along frequency on the percussive one.
///
/// The settings are the dsp's [`HpssConfig`]: the two median windows and the mask rule, fixed when
/// the node is built. Under a soft rule, and under a binary one with no margin, the two outputs sum
/// to the input late by the latency. Under a binary rule with a margin above 1, what neither mask
/// takes is on neither output. One mask serves every channel, so a stereo image stays.
///
/// # Ports
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio output 0: the harmonic part, of the same map;
/// 3. audio output 1: the percussive part, of the same map.
///
/// # Latency, tail and idle
///
/// The latency is the dsp's: the window and the lookahead of the median along time,
/// `time.half()` hops. After the last nonzero input both outputs end within the latency and the
/// dsp's tail (a window less one frame). The node then writes zeros and reports idle. The next
/// nonzero input starts the stream again from silence at its frame. A sample of the input that is
/// not finite reads as 0.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_spectral::{HopSize, Hpss, HpssConfig, WindowLength};
/// use tutti_units::Samples;
///
/// let mut hpss = Hpss::<f32>::new(
///     ChannelMap::MONO,
///     WindowLength::new(Samples::new(1_024)).unwrap(),
///     HopSize::new(Samples::new(256)).unwrap(),
///     HpssConfig::default(),
/// )?;
/// let (declaration, _processor) = hpss.prepare(&RenderConfig::default()).unwrap();
/// assert_eq!(declaration.audio_outputs().len(), 2);
/// // The window and 8 hops of lookahead.
/// assert_eq!(declaration.latency().get(), Samples::new(1_024 + 8 * 256));
/// # Ok::<(), tutti_nodes_spectral::StftError>(())
/// ```
#[derive(Debug)]
pub struct Hpss<F> {
    map: ChannelMap,
    window: WindowLength,
    hop: HopSize,
    config: HpssConfig,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> Hpss<F> {
    /// A separation of `map` with a Hann window of `window` frames advanced by `hop`, under
    /// `config`.
    ///
    /// # Errors
    ///
    /// A [`StftError`] when the squared window does not overlap-add to a constant at that hop.
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        config: HpssConfig,
    ) -> Result<Self, StftError> {
        cola(SampleRate::HZ_48000, window, hop)?;
        Ok(Self {
            map,
            window,
            hop,
            config,
            float: PhantomData,
        })
    }
}

/// The harmonic processor and the percussive one, their outputs one after the other.
struct HpssEngine<F: Float + FftFloat> {
    harmonic: dsp::Hpss<F>,
    percussive: dsp::Hpss<F>,
}

impl<F: Float + FftFloat> Engine<F> for HpssEngine<F> {
    fn reset(&mut self) {
        self.harmonic.reset();
        self.percussive.reset();
    }

    fn process(&mut self, input: Planes<'_, F>, mut output: PlanesMut<'_, F>) {
        let width = self.harmonic.width().count();
        for (part, channels) in [
            (&mut self.harmonic, 0..width),
            (&mut self.percussive, width..2 * width),
        ] {
            let mut to = output.slice_channels_mut(channels);
            if part.process(input, to.reborrow()).is_err() {
                to.silence();
            }
        }
    }
}

impl<F: Float + FftFloat> Node<F> for Hpss<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let harmonic = ports.audio_output(self.map);
        let percussive = ports.audio_output(self.map);
        let width = self.map.channels();
        let part = |part| dsp::Hpss::<F>::new(width, geometry, self.config, part);
        let engine = HpssEngine {
            harmonic: part(Part::Harmonic),
            percussive: part(Part::Percussive),
        };
        let latency = engine.harmonic.latency();
        ports.set_latency(latency);
        let ring = ring(latency, engine.harmonic.tail());
        let processor = Streamed::new(
            engine,
            vec![(signal, width.count())],
            vec![(harmonic, width.count()), (percussive, width.count())],
            ring,
            config.max_block().get(),
        )
        .ok_or_else(|| PrepareError::failed("too many channels"))?;
        Ok((ports, Box::new(processor)))
    }
}
