//! The node that splits tones from drum hits, and its knobs.

use crate::geometry::cola;
use crate::stream::{Engine, Streamed, ring};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{
    self as dsp, HpssConfig, KernelLength, Margin, MaskKind, MaskRule, Part, Power,
};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_controls::{Choice, Control, DesignedValues, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::SampleRate;

/// The knobs of an [`Hpss`]. Clones are the same knobs.
#[derive(Clone, Debug, Controls)]
pub struct HpssControls {
    /// Whether each frequency goes whole to one side (binary) or is shared between them (soft).
    pub mask: Param<MaskKind>,
    /// How much stronger one side must be to take a frequency, for a binary mask. Its control input
    /// is added, and the sum kept from [`Margin::MIN`] to [`Margin::MAX`].
    pub margin: Param<Margin>,
    /// How sharply a soft mask decides. Its control input is added, and the sum kept from
    /// [`Power::MIN`] to [`Power::MAX`].
    pub power: Param<Power>,
    /// How many neighbouring frequencies are compared to find what is spread out: an odd number.
    pub frequency: Param<KernelLength>,
    /// How many pieces over time are compared to find what is steady: an odd number.
    ///
    /// One longer than the node was built for reads as the longest. It does not change the latency.
    pub time: Param<KernelLength>,
}

/// Splits a signal into its steady tones and its sudden hits.
///
/// The name is short for *harmonic/percussive source separation*. A sustained note stays at the
/// same frequencies over time: that is the harmonic part. A drum hit is spread over many
/// frequencies at once: that is the percussive part. Each comes out on its own output.
///
/// With a soft mask, the default, the two outputs add up to the input, delayed by the latency. So
/// do they with a binary mask and a margin of 1. With a larger margin, what neither side claims is
/// on neither output. One mask serves every channel, so a stereo image stays put.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | margin control input, mono: added to the margin |
/// | audio input 2 | power control input, mono: added to the power |
/// | audio output 0 | the harmonic part, with the signal's channels |
/// | audio output 1 | the percussive part, with the signal's channels |
///
/// The [knobs](HpssControls) are read as [Changing a control](crate#changing-a-control) says.
///
/// # Latency, tail and idle
///
/// To know whether a sound is steady, the node must look ahead. The latency is the window plus
/// half the longest time comparison, in hops. It stays the same whatever that knob reads. The
/// longest is fixed when the node is built, by
/// [`with_longest_time`](Self::with_longest_time).
///
/// After the input falls silent both outputs end within the latency and one more window, and the
/// node rests. A NaN or infinity in the input reads as 0.
///
/// # Examples
///
/// A steady tone comes out of the harmonic output, and next to nothing out of the percussive one.
/// The node runs alone here, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_spectral::{HopSize, Hpss, HpssConfig, WindowLength};
/// use tutti_units::Samples;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::Frame;
///
/// let window = WindowLength::new(Samples::new(1_024)).ok_or("window")?;
/// let hop = HopSize::new(Samples::new(256)).ok_or("hop")?;
/// let (mut hpss, _knobs) =
///     Hpss::<f32>::new(ChannelMap::MONO, window, hop, HpssConfig::default())?;
///
/// let mut rig = NodeRig::prepare(&mut hpss, RenderConfig::default()).map_err(|e| e.to_string())?;
/// // The window, and 8 hops to look ahead.
/// let latency = 1_024 + 8 * 256;
/// assert_eq!(rig.declaration().latency().get(), Samples::new(latency));
/// let [signal, _margin, _power] = rig.declaration().audio_inputs().indices()?;
/// let [harmonic, percussive] = rig.declaration().audio_outputs().indices()?;
/// let tone = |hz: f32, n: usize| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin();
/// let (mut steady, mut hits) = (Vec::new(), Vec::new());
/// for block in 0..64usize {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0)[..512].iter_mut().enumerate() {
///         *x = tone(1_500.0, block * 512 + i);
///     }
/// #     let start = OutputFrame::new(
/// #         Frame::new(block as u64 * 512),
/// #         Alignment::ZERO,
/// #         Arrival::ZERO,
/// #     );
///     rig.run(Samples::new(512), start)?;
///     steady.extend_from_slice(&rig.audio_output(harmonic).plane(0)[..512]);
///     hits.extend_from_slice(&rig.audio_output(percussive).plane(0)[..512]);
/// }
///
/// for n in 16_384..32_768 {
///     // Together they are the input, late by the latency.
///     assert!((steady[n] + hits[n] - tone(1_500.0, n - latency)).abs() < 0.001);
///     // And nearly all of it is on the harmonic side.
///     assert!(hits[n].abs() < 0.05);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Hpss<F> {
    map: ChannelMap,
    window: WindowLength,
    hop: HopSize,
    longest: KernelLength,
    cells: HpssControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> Hpss<F> {
    /// Creates a separation for the channels of `map`, starting at `config`, and its knobs.
    ///
    /// A margin or power that `config` does not give starts at [`Margin::NONE`] or
    /// [`Power::WIENER`].
    ///
    /// # Errors
    ///
    /// Returns a [`StftError`] if the hop is not a quarter of the window or that divided by a whole
    /// number.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spectral::{HopSize, Hpss, HpssConfig, MaskKind, Margin, WindowLength};
    /// use tutti_units::Samples;
    ///
    /// let window = WindowLength::new(Samples::new(2_048)).ok_or("window")?;
    /// let hop = HopSize::new(Samples::new(512)).ok_or("hop")?;
    /// let (_node, knobs) = Hpss::<f32>::new(ChannelMap::STEREO, window, hop, HpssConfig::default())?;
    /// assert_eq!(knobs.mask.load(), MaskKind::Soft);
    /// assert_eq!(knobs.margin.load(), Margin::NONE);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        config: HpssConfig,
    ) -> Result<(Self, HpssControls), StftError> {
        cola(SampleRate::HZ_48000, window, hop)?;
        let (mask, margin, power) = match config.rule {
            MaskRule::Binary(margin) => (MaskKind::Binary, margin, Power::WIENER),
            MaskRule::Soft(power) => (MaskKind::Soft, Margin::NONE, power),
        };
        let controls = HpssControls {
            mask: Param::new(mask),
            margin: Param::new(margin),
            power: Param::new(power),
            frequency: Param::new(config.frequency),
            time: Param::new(config.time),
        };
        let node = Self {
            map,
            window,
            hop,
            longest: config.time,
            cells: controls.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }

    /// Lets the time comparison be raised up to `longest` while playing, at the cost of its
    /// latency.
    ///
    /// A `longest` shorter than the one in the starting settings changes nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spectral::{HopSize, Hpss, HpssConfig, KernelLength, WindowLength};
    /// use tutti_units::Samples;
    ///
    /// let window = WindowLength::new(Samples::new(2_048)).ok_or("window")?;
    /// let hop = HopSize::new(Samples::new(512)).ok_or("hop")?;
    /// let (node, knobs) = Hpss::<f32>::new(ChannelMap::MONO, window, hop, HpssConfig::default())?;
    /// let longer = KernelLength::new(31).ok_or("odd")?;
    /// let node = node.with_longest_time(longer);
    /// knobs.time.store(longer);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_longest_time(mut self, longest: KernelLength) -> Self {
        self.longest = longest.max(self.longest);
        self
    }
}

/// The dsp separation and its controls; its output is the harmonic part's channels and then the
/// percussive part's.
struct HpssEngine<F: Float + FftFloat> {
    hpss: dsp::Hpss<F>,
    mask: Choice<MaskKind>,
    margin: Control<Margin>,
    power: Control<Power>,
    frequency: Choice<KernelLength>,
    time: Choice<KernelLength>,
    designed: DesignedValues<5>,
}

impl<F: Float + FftFloat> Engine<F> for HpssEngine<F> {
    fn restart(&mut self) {
        self.hpss.restart();
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let (margin, power) = match at {
            Some((inputs, frame)) => (
                self.margin.value_at(inputs, frame),
                self.power.value_at(inputs, frame),
            ),
            None => (self.margin.value(), self.power.value()),
        };
        let (mask, frequency, time) =
            (self.mask.value(), self.frequency.value(), self.time.value());
        let values = [
            f64::from(mask.to_step()),
            margin,
            power,
            f64::from(frequency.to_step()),
            f64::from(time.to_step()),
        ];
        if self.designed.update(values) {
            self.hpss
                .set_rule(mask.rule(Margin::clamped(margin), Power::clamped(power)));
            self.hpss.set_frequency(frequency);
            self.hpss.set_time(time);
        }
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.margin.is_silent(inputs) && self.power.is_silent(inputs)
    }

    fn process(&mut self, input: Planes<'_, F>, mut output: PlanesMut<'_, F>) {
        if self.hpss.process(input, output.reborrow()).is_err() {
            output.silence();
        }
    }
}

impl<F: Float + FftFloat> Node<F> for Hpss<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let width = self.map.channels();
        // Both parts side by side are twice the channels.
        ChannelCount::try_from(2 * width.count())
            .map_err(|_| PrepareError::failed("too many channels"))?;
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let margin = Control::declare(
            &mut ports,
            self.cells.margin.clone(),
            LinearLaw,
            Margin::MIN..=Margin::MAX,
        );
        let power = Control::declare(
            &mut ports,
            self.cells.power.clone(),
            LinearLaw,
            Power::MIN..=Power::MAX,
        );
        let mask = ports.choice(self.cells.mask.clone());
        let frequency = ports.choice(self.cells.frequency.clone());
        let time = ports.choice(self.cells.time.clone());
        let harmonic = ports.audio_output(self.map);
        let percussive = ports.audio_output(self.map);
        let settings = HpssConfig::new(
            time.value().min(self.longest),
            frequency.value(),
            MaskRule::Soft(Power::WIENER),
        );
        let mut engine = HpssEngine {
            hpss: dsp::Hpss::<F>::new(width, geometry, settings, Part::HarmonicAndPercussive)
                .with_longest_time(self.longest),
            mask,
            margin,
            power,
            frequency,
            // No cell reads as NaN, so the first `aim` designs.
            time,
            designed: DesignedValues::new([f64::NAN; 5]),
        };
        engine.aim(None);
        let latency = engine.hpss.latency();
        ports.set_latency(latency);
        let ring = ring(latency, engine.hpss.tail(Idle::FLOOR));
        let processor = Streamed::new(
            engine,
            vec![(signal, width.count())],
            vec![(harmonic, width.count()), (percussive, width.count())],
            ring,
            config.max_block().get(),
        )
        .ok_or_else(|| PrepareError::failed("too many channels"))?;
        Ok(ports.finish(processor))
    }
}
