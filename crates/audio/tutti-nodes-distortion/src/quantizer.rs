//! The quantizer node: dither, noise shaping and the requantization to a sample format.

use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Interleaved, InterleavedMut, Sample};
use tutti_dsp_quantization as dsp;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_idle::Idle;
use tutti_rt_metrics::SharedCounter;
use tutti_units::{Samples, Tail};

/// The most frames the node hands the dsp quantizer in one call, the length of its interleaved
/// buffers.
const CHUNK: usize = 64;

/// What a [`Quantizer`] reports; clones share the counts.
#[derive(Clone, Debug, Default)]
pub struct QuantizerReadings {
    /// The samples, over all channels, that fell outside the format's range and were clipped to it,
    /// since the node was built. It only grows.
    pub clipped: SharedCounter<Samples>,
}

/// A requantizer to the sample format `I`, with dither and noise shaping, over
/// tutti-dsp-quantization's `Quantizer`: what a signal is on the way to a 16 or 24 bit file or
/// device, heard in the graph's own format.
///
/// Each sample gets the dither's noise, one step of `I` wide, is rounded to `I` (half to even,
/// clipped to the range, NaN as silence) and is converted back to `F`. With
/// [`with_noise_shaping`](Self::with_noise_shaping) the error is fed back through a filter that
/// moves it in the spectrum. A format with no step (`f32`, `f64`) is passed through as the
/// conversion alone.
///
/// A step of `i32` is finer than `f32` resolves, and dither for `I24` sits on the grid of an `f32`
/// near full scale: for a format wider than 16 bits use `F = f64`.
///
/// # Ports
///
/// The declaration is audio input 0, the signal, and audio output 0, the requantized signal, both
/// of the [`ChannelMap`] given to [`new`](Self::new). There are no controls.
///
/// # The noise
///
/// The dither is a stream seeded when the node is built: the same seed, width and shape give the
/// same noise, and every [`prepare`](Node::prepare) starts it again. It is drawn a sample at a time,
/// frame by frame and channel by channel, so the channels get different noise and the output does
/// not depend on where the blocks were cut. It counts the frames the node is called for, so a node
/// added mid-stream starts its noise there.
///
/// # Latency and idle
///
/// There is no latency. With no dither and no noise shaping the node has no state and silence gives
/// exact zeros, so it reports idle in the first block of silence. With dither it is a source of
/// noise and never reports. With noise shaping and no dither it never reports either: the dsp
/// states no tail for the error its filter feeds back.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_distortion::{DitherShape, NoiseShaping, Quantizer};
/// use tutti_units::SampleRate;
///
/// let (quantizer, readings) =
///     Quantizer::<f32, i16>::new(ChannelMap::STEREO, Some(DitherShape::Triangular), 1);
/// let mut shaped = quantizer.with_noise_shaping(NoiseShaping::psychoacoustic(SampleRate::HZ_48000));
/// let (declaration, _processor) = prepare_alone(&mut shaped, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// assert_eq!(readings.clipped.get(), Default::default());
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Quantizer<F, I = i16> {
    map: ChannelMap,
    dither: Option<dsp::DitherShape>,
    seed: u64,
    shaping: Option<dsp::NoiseShaping>,
    readings: QuantizerReadings,
    types: PhantomData<fn() -> (F, I)>,
}

impl<F: Float, I: Sample + Send + 'static> Quantizer<F, I> {
    /// A quantizer of `map` with `dither` of the noise seeded by `seed` (`None` adds no noise) and no
    /// noise shaping, and what it reports.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        dither: Option<dsp::DitherShape>,
        seed: u64,
    ) -> (Self, QuantizerReadings) {
        let readings = QuantizerReadings::default();
        let node = Self {
            map,
            dither,
            seed,
            shaping: None,
            readings: readings.clone(),
            types: PhantomData,
        };
        (node, readings)
    }

    /// This quantizer with its error fed back through `shaping`. The filter has no rate of its own:
    /// design it for the rate the graph renders at.
    #[must_use]
    pub fn with_noise_shaping(mut self, shaping: dsp::NoiseShaping) -> Self {
        self.shaping = Some(shaping);
        self
    }
}

impl<F: Float, I: Sample + Send + 'static> Node<F> for Quantizer<F, I> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let out = ports.audio_output(self.map);
        let width = self.map.channels();
        let mut quantizer = dsp::Quantizer::new(width, self.dither, self.seed);
        if let Some(shaping) = &self.shaping {
            quantizer = quantizer.with_noise_shaping(shaping);
        }
        let stateless = self.dither.is_none() && self.shaping.is_none();
        let processor = QuantizerProcessor {
            quantizer,
            idle: Idle::new(if stateless { Tail::None } else { Tail::Unknown }),
            input: vec![F::ZERO; width.count() * CHUNK],
            output: vec![I::SILENCE; width.count() * CHUNK],
            width,
            clipped: self.readings.clipped.clone(),
            signal,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct QuantizerProcessor<F: Float, I> {
    quantizer: dsp::Quantizer<F>,
    idle: Idle,
    /// One chunk of the signal, interleaved.
    input: Vec<F>,
    /// One chunk of the quantized signal, interleaved.
    output: Vec<I>,
    width: ChannelCount,
    clipped: SharedCounter<Samples>,
    signal: AudioInput,
    out: AudioOutput,
}

impl<F: Float, I: Sample + Send + 'static> Processor<F> for QuantizerProcessor<F, I> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A quantizer has nothing to move over skipped frames.
        let _ = self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            let width = self.width.count();
            let total = frames.get();
            let mut start = 0;
            while start < total {
                let chunk = CHUNK.min(total - start);
                for c in 0..width {
                    let plane = &signal.plane(c)[start..start + chunk];
                    for (n, &x) in plane.iter().enumerate() {
                        self.input[n * width + c] = x;
                    }
                }
                let used = chunk * width;
                let views = (
                    Interleaved::new(&self.input[..used], self.width),
                    InterleavedMut::new(&mut self.output[..used], self.width),
                );
                // The views are of the quantizer's width by construction; a refusal writes silence.
                let done = match views {
                    (Ok(input), Ok(quantized)) => self.quantizer.process(input, quantized).ok(),
                    _ => None,
                };
                match done {
                    Some(clipped) => self.clipped.add(Samples::new(clipped as usize)),
                    None => self.output[..used].fill(I::SILENCE),
                }
                for c in 0..width {
                    let plane = &mut output.plane_mut(c)[start..start + chunk];
                    for (n, y) in plane.iter_mut().enumerate() {
                        *y = self.output[n * width + c].convert_to::<F>();
                    }
                }
                start += chunk;
            }
        }
        if self.idle.rest(quiet, frames, || self.quantizer.reset()) {
            io.report_idle();
        }
    }
}
