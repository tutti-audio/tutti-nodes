//! The vocoder node and its knobs.

use crate::geometry::cola;
use crate::stream::{Engine, Streamed, ring};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{self as dsp, CrossSynthesisError, Lifter};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_controls::{Choice, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Losses, SampleRate};

/// What a [`CrossSynthesizer`] reports. Clones read the same count.
#[derive(Clone, Debug)]
pub struct CrossSynthesizerReadings {
    /// The settings of the [`lifter`](CrossSynthesizerControls::lifter) that were refused since the
    /// node was built, in the [`refused`](Losses::refused) field.
    pub losses: Counter<Losses>,
}

/// The knob of a [`CrossSynthesizer`] and what it reports. Clones are the same.
#[derive(Clone, Debug, Controls)]
pub struct CrossSynthesizerControls {
    /// How fine the outline of the modulator's sound is that the carrier takes on: a small value
    /// follows only its broad shape, a large one more detail.
    ///
    /// It must be under half the window. A larger one is refused: the node keeps the one it has and
    /// counts it in [`losses`](CrossSynthesizerReadings::losses).
    pub lifter: Param<Lifter>,
    /// What the node reports.
    #[controls(skip)]
    pub readings: CrossSynthesizerReadings,
}

/// Why a [`CrossSynthesizer`] could not be created.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CrossSynthesizerError {
    /// The hop does not fit the window.
    #[error(transparent)]
    Geometry(#[from] StftError),
    /// The window is odd, or the lifter does not fit it.
    #[error(transparent)]
    Envelope(#[from] CrossSynthesisError),
}

/// Why a [`CrossSynthesizer`] cannot be prepared again.
#[derive(Debug, thiserror::Error)]
#[error("the node's count of refused cutoffs is already a processor's")]
struct AlreadyPrepared;

/// A *vocoder*: makes one sound speak with the shape of another.
///
/// It takes two signals. The **carrier** gives the pitch and texture, often a synthesizer chord.
/// The **modulator** gives the changing shape, often a voice. The output is the carrier with the
/// modulator's outline of loud and quiet frequencies, so the chord seems to talk.
///
/// Each channel of the carrier takes the shape of the same channel of the modulator. The level
/// follows the modulator too: when it is silent, so is the output.
///
/// For how the sound is cut into pieces, see [Choosing the window and
/// hop](crate::PitchShifter#choosing-the-window-and-hop).
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the carrier, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the modulator, with the same channels |
/// | audio output 0 | the result, with the same channels |
///
/// It has no control input. The [lifter](CrossSynthesizerControls::lifter) is read every 16
/// frames and applies from the next piece.
///
/// # Latency, tail and idle
///
/// The latency is the window. After both inputs fall silent the output ends within two windows,
/// and the node rests. A NaN or infinity in an input reads as 0.
///
/// # Examples
///
/// A sound given its own shape is unchanged, only late by the window. The node runs alone here,
/// without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_spectral::{CrossSynthesizer, HopSize, Lifter, WindowLength};
/// use tutti_units::Samples;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::Frame;
///
/// let window = WindowLength::new(Samples::new(1_024)).ok_or("window")?;
/// let hop = HopSize::new(Samples::new(256)).ok_or("hop")?;
/// let lifter = Lifter::new(30).ok_or("lifter")?;
/// let (mut vocoder, _knobs) =
///     CrossSynthesizer::<f32>::new(ChannelMap::MONO, window, hop, lifter)?;
///
/// let mut rig = NodeRig::prepare(&mut vocoder, RenderConfig::default()).map_err(|e| e.to_string())?;
/// let [carrier, modulator] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let tone = |hz: f32, n: usize| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin();
/// let mut heard = Vec::new();
/// for block in 0..8usize {
///     for (i, x) in rig.audio_input_mut(carrier).plane_mut(0)[..512].iter_mut().enumerate() {
///         *x = tone(1_500.0, block * 512 + i);
///     }
///     for (i, x) in rig.audio_input_mut(modulator).plane_mut(0)[..512].iter_mut().enumerate() {
///         *x = tone(1_500.0, block * 512 + i);
///     }
/// #     let start = OutputFrame::new(
/// #         Frame::new(block as u64 * 512),
/// #         Alignment::ZERO,
/// #         Arrival::ZERO,
/// #     );
///     rig.run(Samples::new(512), start)?;
///     heard.extend_from_slice(&rig.audio_output(out).plane(0)[..512]);
/// }
///
/// for n in 2_048..4_096 {
///     assert!((heard[n] - tone(1_500.0, n - 1_024)).abs() < 0.001);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct CrossSynthesizer<F> {
    map: ChannelMap,
    window: WindowLength,
    hop: HopSize,
    lifter: Lifter,
    cells: CrossSynthesizerControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> CrossSynthesizer<F> {
    /// Creates a vocoder for the channels of `map`, and its knob.
    ///
    /// `window` and `hop` set the pieces the sound is processed in, and `lifter` is where the knob
    /// starts.
    ///
    /// # Errors
    ///
    /// Returns [`CrossSynthesizerError::Geometry`] if the hop is not a quarter of the window or
    /// that divided by a whole number. Returns [`CrossSynthesizerError::Envelope`] if the window is
    /// odd or the lifter is not under half of it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spectral::{CrossSynthesizer, HopSize, Lifter, WindowLength};
    /// use tutti_units::Samples;
    ///
    /// let window = WindowLength::new(Samples::new(1_024)).ok_or("window")?;
    /// let hop = HopSize::new(Samples::new(256)).ok_or("hop")?;
    /// let new = |lifter| CrossSynthesizer::<f32>::new(ChannelMap::MONO, window, hop, lifter);
    /// assert!(new(Lifter::new(30).ok_or("lifter")?).is_ok());
    /// assert!(new(Lifter::new(600).ok_or("lifter")?).is_err()); // not under 512
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        lifter: Lifter,
    ) -> Result<(Self, CrossSynthesizerControls), CrossSynthesizerError> {
        dsp::CrossSynthesizer::<F>::new(cola(SampleRate::HZ_48000, window, hop)?, lifter)?;
        let (_, losses) = counter::<Losses>();
        let controls = CrossSynthesizerControls {
            lifter: Param::new(lifter),
            readings: CrossSynthesizerReadings { losses },
        };
        let node = Self {
            map,
            window,
            hop,
            lifter,
            cells: controls.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

/// A dsp synthesizer for each channel, whose carrier and modulator planes are not beside each
/// other in the node's.
struct CrossEngine<F: Float + FftFloat> {
    channels: Vec<dsp::CrossSynthesizer<F>>,
    /// The carrier and the modulator of one channel, a plane of the run each.
    pair: Vec<F>,
    /// The synthesizer's two output planes.
    out: Vec<F>,
    lifter: Choice<Lifter>,
    /// The cutoff last given to the synthesizers, taken or refused.
    designed: Lifter,
    losses: CounterWriter<Losses>,
}

impl<F: Float + FftFloat> Engine<F> for CrossEngine<F> {
    fn restart(&mut self) {
        for channel in &mut self.channels {
            channel.restart();
        }
    }

    fn aim(&mut self, _at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let lifter = self.lifter.value();
        if lifter == self.designed {
            return;
        }
        self.designed = lifter;
        let mut refused = false;
        for channel in &mut self.channels {
            refused |= channel.set_lifter(lifter).is_err();
        }
        if refused {
            self.losses.add(Losses::refused(1));
        }
    }

    fn process(&mut self, input: Planes<'_, F>, mut output: PlanesMut<'_, F>) {
        let frames = input.frames().get();
        let width = self.channels.len();
        for (c, synth) in self.channels.iter_mut().enumerate() {
            let pair = &mut self.pair[..2 * frames];
            pair[..frames].copy_from_slice(input.plane(c));
            pair[frames..].copy_from_slice(input.plane(width + c));
            let to = output.plane_mut(c);
            let (Ok(pair), Ok(out)) = (
                Planes::new(pair, ChannelCount::STEREO),
                PlanesMut::new(&mut self.out[..2 * frames], ChannelCount::STEREO),
            ) else {
                to.fill(F::ZERO);
                continue;
            };
            if synth.process(pair, out).is_ok() {
                to.copy_from_slice(&self.out[..frames]);
            } else {
                to.fill(F::ZERO);
            }
        }
    }
}

impl<F: Float + FftFloat> Node<F> for CrossSynthesizer<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let Some(losses) = self.cells.readings.losses.reopen() else {
            return Err(PrepareError::failed(AlreadyPrepared));
        };
        let mut ports = Ports::new();
        let carrier = ports.audio_input(self.map);
        let modulator = ports.audio_input(self.map);
        let lifter = ports.choice(self.cells.lifter.clone());
        let out = ports.audio_output(self.map);
        let width = self.map.channels().count();
        let block = config.max_block().get();
        let channels = (0..width)
            .map(|_| dsp::CrossSynthesizer::new(geometry, self.lifter))
            .collect::<Result<Vec<_>, _>>()
            .map_err(PrepareError::failed)?;
        // Every channel has the same latency and tail, and a map has at least one.
        let Some(first) = channels.first() else {
            return Err(PrepareError::failed("no channels"));
        };
        let (latency, tail) = (first.latency(), first.tail(Idle::FLOOR));
        ports.set_latency(latency);
        let engine = CrossEngine {
            channels,
            pair: vec![F::ZERO; 2 * block],
            out: vec![F::ZERO; 2 * block],
            lifter,
            designed: self.lifter,
            losses,
        };
        let processor = Streamed::new(
            engine,
            vec![(carrier, width), (modulator, width)],
            vec![(out, width)],
            ring(latency, tail),
            block,
        )
        .ok_or_else(|| PrepareError::failed("too many channels"))?;
        Ok(ports.finish(processor))
    }
}
