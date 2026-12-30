//! The quantizer node: dither, noise shaping and the requantization to a sample format.

use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Interleaved, InterleavedMut, Sample};
use tutti_dsp_quantization as dsp;
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::Controls;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::{Latency, Samples, Tail};

/// The most frames the node hands the dsp quantizer in one call, the length of its interleaved
/// buffers.
const CHUNK: usize = 64;

/// What a [`Quantizer`] reports.
///
/// Clones share the counts, so any thread can read them.
#[derive(Clone, Debug, Controls)]
pub struct QuantizerReadings {
    /// The number of samples, over all channels, that were too loud for the format and were
    /// clipped.
    ///
    /// It counts since the node was made, and only grows.
    #[controls(skip)]
    pub clipped: SharedCounter<Samples>,
}

/// Rounds a signal to a sample format such as 16 bits, and hides the damage.
///
/// This is what happens on the way to a 16 or 24 bit file or sound card. The node does it inside
/// the graph, so you can hear it. `I` is the format (`i16` by default); the output is converted
/// back to the graph's own samples.
///
/// Rounding a quiet sound distorts it. *Dither*, a very quiet noise added first, turns that
/// distortion into a steady hiss. *Noise shaping* moves the hiss to where the ear hears it less.
/// The noise is scaled to one step of `I`.
///
/// Each sample is rounded to the nearest step (halves to the even one) and clipped to the format's
/// range; a NaN becomes silence. A format with no steps (`f32`, `f64`) is only converted.
///
/// For a format wider than 16 bits use `F = f64`. The steps of `i32` are finer than `f32` can hold,
/// and near full scale the dither of a 24-bit format is lost in `f32`.
///
/// # Examples
///
/// Without dither, 0.3 comes out as the nearest 16-bit step, and a sample over full scale is
/// counted:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_distortion::Quantizer;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut quantizer, readings) = Quantizer::<f32, i16>::new(ChannelMap::MONO, None, 0);
///
/// let mut rig = NodeRig::prepare(&mut quantizer, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[..2].copy_from_slice(&[0.3, 2.0]);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(2), start)?;
///
/// let played = rig.audio_output(out).plane(0);
/// assert!(played[0] != 0.3 && (played[0] - 0.3).abs() < 1.0 / 32_767.0);
/// assert!(played[1] <= 1.0);
/// assert_eq!(readings.clipped.get(), Samples::new(1));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio output 0 | the result, with the signal's channels |
///
/// There are no controls.
///
/// # The noise
///
/// The dither is a sequence picked by the *seed*. The same seed, channel count and shape give the
/// same noise, and preparing the node again starts it over. Channels get different noise.
///
/// The output does not depend on how the sound is cut into blocks. The sequence only advances while
/// the node is called, so a node added while playing starts its noise then.
///
/// # Latency and idle
///
/// There is no latency. With neither dither nor noise shaping the node has no memory and rests at
/// the first silent block. With either it never rests.
#[derive(Debug)]
pub struct Quantizer<F, I = i16> {
    map: ChannelMap,
    dither: Option<dsp::DitherShape>,
    seed: u64,
    shaping: Option<dsp::NoiseShaping>,
    clipped: SharedCounterWriter<Samples>,
    types: PhantomData<fn() -> (F, I)>,
}

impl<F: Float, I: Sample + Send + 'static> Quantizer<F, I> {
    /// Creates a quantizer, and returns it with what it reports.
    ///
    /// `dither` of `None` adds no noise; `seed` picks the noise sequence. There is no noise shaping
    /// until [`with_noise_shaping`](Self::with_noise_shaping). See [`Quantizer`] for an example.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        dither: Option<dsp::DitherShape>,
        seed: u64,
    ) -> (Self, QuantizerReadings) {
        let (clipped_writer, clipped) = shared_counter();
        let node = Self {
            map,
            dither,
            seed,
            shaping: None,
            clipped: clipped_writer,
            types: PhantomData,
        };
        (node, QuantizerReadings { clipped })
    }

    /// Adds noise shaping: the rounding error is fed back through a filter that moves it in pitch.
    ///
    /// The filter has no sample rate of its own, so design it for the rate the graph plays at.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_distortion::{DitherShape, NoiseShaping, Quantizer};
    /// use tutti_units::SampleRate;
    ///
    /// let (quantizer, _readings) =
    ///     Quantizer::<f32, i16>::new(ChannelMap::STEREO, Some(DitherShape::Triangular), 1);
    /// let shaped = quantizer.with_noise_shaping(NoiseShaping::psychoacoustic(SampleRate::HZ_48000));
    /// # let _ = shaped;
    /// ```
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
            idle: Idle::new(
                Latency::ZERO,
                if stateless { Tail::None } else { Tail::Unknown },
            ),
            input: vec![F::ZERO; width.count() * CHUNK],
            output: vec![I::SILENCE; width.count() * CHUNK],
            width,
            clipped: self.clipped.clone(),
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
    clipped: SharedCounterWriter<Samples>,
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
