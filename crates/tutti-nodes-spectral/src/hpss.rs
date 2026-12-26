//! The harmonic/percussive separation node and its controls.

use crate::geometry::cola;
use crate::stream::{Engine, Streamed, ring};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spectral_mask::{
    self as dsp, HpssConfig, KernelLength, Margin, MaskKind, MaskRule, Part, Power,
};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports, Setting};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::SampleRate;

/// The cells an app writes to move an [`Hpss`]; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct HpssControls {
    /// The kind of mask rule.
    pub mask: Param<MaskKind>,
    /// The margin of a binary mask, a factor. A control input adds to it, and the sum stops at
    /// [`Margin::MIN`] and [`Margin::MAX`].
    pub margin: Param<Margin>,
    /// The power of a soft mask, an exponent. A control input adds to it, and the sum stops at
    /// [`Power::MIN`] and [`Power::MAX`].
    pub power: Param<Power>,
    /// The window of the median along frequency, in bins.
    pub frequency: Param<KernelLength>,
    /// The window of the median along time, in analysis frames, up to the longest the node was
    /// built with ([`Hpss::with_longest_time`]): a longer one reads as that. It moves no latency.
    pub time: Param<KernelLength>,
}

/// The harmonic/percussive separation of a signal over `tutti_dsp_spectral_mask::Hpss`: what is
/// steady along time on the harmonic output, what is broad along frequency on the percussive one,
/// both from one analysis and one pass of the medians.
///
/// The node starts at the settings of the dsp's [`HpssConfig`]. The mask rule and the windows of
/// both medians are [controls](HpssControls). The longest window along time sets the latency, so it
/// is fixed when the node is built: the config's, or a longer one given to
/// [`with_longest_time`](Self::with_longest_time). Under a soft rule, and under a binary
/// one with no margin, the two outputs sum to the input late by the latency. Under a binary rule
/// with a margin above 1, what neither mask takes is on neither output. One mask serves every
/// channel, so a stereo image stays.
///
/// # Ports
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the margin control input, mono, added to the margin;
/// 3. audio input 2: the power control input, mono, added to the power;
/// 4. audio output 0: the harmonic part, of the signal's map;
/// 5. audio output 1: the percussive part, of the signal's map.
///
/// # Controls
///
/// The controls are read at every frame that is a multiple of 16 counted from frame 0 of the
/// graph's outputs, and apply from the next analysis frame.
///
/// # Latency, tail and idle
///
/// The latency is the dsp's: the window and the lookahead of the longest median along time,
/// `longest.half()` hops, whatever window along time is in force. After the last nonzero input both outputs end within the latency and the
/// dsp's tail (a window less one frame). The node then writes zeros and reports idle. The next
/// nonzero input starts the stream again from silence at its frame. A sample of the input that is
/// not finite reads as 0.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_spectral::{HopSize, Hpss, HpssConfig, MaskKind, WindowLength};
/// use tutti_units::Samples;
///
/// let (mut hpss, controls) = Hpss::<f32>::new(
///     ChannelMap::MONO,
///     WindowLength::new(Samples::new(1_024)).unwrap(),
///     HopSize::new(Samples::new(256)).unwrap(),
///     HpssConfig::default(),
/// )?;
/// controls.mask.store(MaskKind::Binary);
/// let (declaration, _processor) = prepare_alone(&mut hpss, &RenderConfig::default()).unwrap();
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
    longest: KernelLength,
    cells: HpssControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat> Hpss<F> {
    /// A separation of `map` with a Hann window of `window` frames advanced by `hop`, under
    /// `config`, and the cells that move it. A margin or a power `config`'s rule does not state
    /// starts at [`Margin::NONE`] or [`Power::WIENER`].
    ///
    /// # Errors
    ///
    /// A [`StftError`] when the squared window does not overlap-add to a constant at that hop.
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

    /// The same separation whose window along time can be moved up to `longest`, with the latency
    /// of `longest`. A `longest` shorter than the config's window along time is that window.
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
    mask: Setting<MaskKind>,
    margin: Control<Margin>,
    power: Control<Power>,
    frequency: Setting<KernelLength>,
    time: Setting<KernelLength>,
    designed: DesignedValues<5>,
}

impl<F: Float + FftFloat> Engine<F> for HpssEngine<F> {
    fn reset(&mut self) {
        self.hpss.reset();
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
            Offset::Linear,
            Margin::MIN..=Margin::MAX,
        );
        let power = Control::declare(
            &mut ports,
            self.cells.power.clone(),
            Offset::Linear,
            Power::MIN..=Power::MAX,
        );
        let mask = ports.setting(self.cells.mask.clone());
        let frequency = ports.setting(self.cells.frequency.clone());
        let time = ports.setting(self.cells.time.clone());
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
        let ring = ring(latency, engine.hpss.tail());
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
