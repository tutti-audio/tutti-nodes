//! The noise removal node.

use crate::geometry::cola;
use crate::rule::TunedRule;
use crate::stream::{Engine, Streamed, ring};
use arc_lend::{Publisher, Reader};
use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{
    self as dsp, MaskError, MinimumStatistics, NoiseProfile, NoiseSource, SearchWindow,
};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_controls::Ports;
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::Controls;
use tutti_spectrum::{Bin, ColumnCount, GridError, Spectrum, SpectrumMut};
use tutti_units::{SampleRate, Seconds};

/// Why a [`Denoiser`] could not be created.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DenoiserError {
    /// The hop does not fit the window.
    #[error(transparent)]
    Geometry(#[from] StftError),
    /// The noise profile or the rule is for another number of frequencies than the window has.
    #[error(transparent)]
    Bins(#[from] MaskError),
}

/// The knobs of the rule of a [`Denoiser`] made with [`new`](Denoiser::new), and its noise profile.
///
/// Clones are the same knobs and the same profile, so one can go to the thread that measures the
/// noise.
#[derive(Clone, Controls)]
pub struct DenoiserControls<F, R: TunedRule> {
    /// The settings of the rule, such as [`SubtractionControls`](crate::SubtractionControls).
    pub rule: R::Cells,
    /// The noise that the signal is compared with. See [`ProfileCell::publish`] to replace it.
    #[controls(skip)]
    pub profile: ProfileCell<F>,
}

// Derived, it would ask `Debug` of the rule, which is not a field.
impl<F, R: TunedRule> fmt::Debug for DenoiserControls<F, R>
where
    ProfileCell<F>: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DenoiserControls")
            .field("rule", &self.rule)
            .field("profile", &self.profile)
            .finish()
    }
}

// A session shares the controls between threads, whatever the rule.
const _: () = {
    const fn is_shared_by_threads<T: Send + Sync>() {}
    const fn any_rule<R: TunedRule>() {
        is_shared_by_threads::<DenoiserControls<f32, R>>();
    }
    any_rule::<dsp::SpectralSubtraction>();
};

/// Replaces the noise profile of a [`Denoiser`] while it plays. Clones replace the same one.
///
/// See [`publish`](Self::publish) for an example.
#[derive(Debug)]
pub struct ProfileCell<F> {
    bins: ColumnCount<Bin>,
    publisher: Publisher<NoiseProfile<F>>,
}

impl<F> Clone for ProfileCell<F> {
    fn clone(&self) -> Self {
        Self {
            bins: self.bins,
            publisher: self.publisher.clone(),
        }
    }
}

impl<F: Float + FftFloat> ProfileCell<F> {
    /// Makes `profile` the noise from the next piece of sound on.
    ///
    /// It allocates and frees memory, so do not call it from the audio thread.
    ///
    /// # Errors
    ///
    /// Returns [`MaskError::Shape`] if `profile` does not have the window's `window / 2 + 1`
    /// frequencies. The old noise stays.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spectral::{
    ///     Bin, ColumnCount, Denoiser, HopSize, NoiseProfile, SpectralSubtraction, WindowLength,
    /// };
    /// use tutti_units::Samples;
    ///
    /// let window = WindowLength::new(Samples::new(1_024)).ok_or("window")?;
    /// let hop = HopSize::new(Samples::new(256)).ok_or("hop")?;
    /// let silent = |bins| NoiseProfile::<f32>::silent(ColumnCount::<Bin>::new(bins));
    /// let (_node, controls) = Denoiser::new(
    ///     ChannelMap::MONO,
    ///     window,
    ///     hop,
    ///     SpectralSubtraction::default(),
    ///     silent(513), // 1024 / 2 + 1
    /// )?;
    ///
    /// assert!(controls.profile.publish(silent(513)).is_ok());
    /// assert!(controls.profile.publish(silent(257)).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn publish(&self, profile: NoiseProfile<F>) -> Result<(), MaskError> {
        check_bins(self.bins, profile.bins())?;
        self.publisher.publish(profile);
        Ok(())
    }
}

fn check_bins(expected: ColumnCount<Bin>, found: ColumnCount<Bin>) -> Result<(), MaskError> {
    if expected == found {
        return Ok(());
    }
    Err(GridError::Width {
        axis: "bin",
        expected: expected.get(),
        found: found.get(),
    }
    .into())
}

mod sealed {
    pub trait Sealed {}
    impl<F> Sealed for super::ProfileCell<F> {}
    impl Sealed for super::SearchWindow {}
}

/// Where a [`Denoiser`] takes its idea of the noise from: a [`ProfileCell`] that you supply, or a
/// [`SearchWindow`] over which it follows the noise itself.
///
/// You cannot implement this trait.
pub trait NoiseSetting<F: Float + FftFloat>: sealed::Sealed + Clone + Send + 'static {
    /// What the node reads the noise from.
    type Source: NoiseSource<F> + Send + 'static;

    /// A source of `bins` bins whose frames are `frame_period` apart.
    #[doc(hidden)]
    fn source(
        &self,
        bins: ColumnCount<Bin>,
        frame_period: Seconds,
        cx: &mut PrepareContext<'_>,
    ) -> Self::Source;
}

impl<F: Float + FftFloat> NoiseSetting<F> for ProfileCell<F> {
    type Source = PublishedProfile<F>;

    fn source(
        &self,
        bins: ColumnCount<Bin>,
        _frame_period: Seconds,
        cx: &mut PrepareContext<'_>,
    ) -> Self::Source {
        let mut reader = cx.reader(&self.publisher);
        let mut current = NoiseProfile::silent(bins);
        let loan = reader.lend();
        // `publish` and the node's constructor take only profiles of these bins.
        let copied = current.copy_from(&loan);
        debug_assert!(copied.is_ok(), "the profile is of the window's bins");
        let seen = loan.seq();
        drop(loan);
        PublishedProfile {
            reader,
            current,
            seen,
        }
    }
}

impl<F: Float + FftFloat> NoiseSetting<F> for SearchWindow {
    type Source = MinimumStatistics<F>;

    fn source(
        &self,
        bins: ColumnCount<Bin>,
        frame_period: Seconds,
        _: &mut PrepareContext<'_>,
    ) -> Self::Source {
        // The tracker reads the input alone.
        MinimumStatistics::new(bins, *self, frame_period)
    }
}

/// The dsp noise source of a [`ProfileCell`]: the profile published last.
#[doc(hidden)]
#[derive(Debug)]
pub struct PublishedProfile<F> {
    reader: Reader<NoiseProfile<F>>,
    current: NoiseProfile<F>,
    seen: u64,
}

impl<F: Float + FftFloat> NoiseSource<F> for PublishedProfile<F> {
    fn bins(&self) -> ColumnCount<Bin> {
        self.current.bins()
    }

    fn observe(&mut self, _noisy: Spectrum<'_, F, Bin>) -> Result<(), MaskError> {
        let loan = self.reader.lend();
        if loan.seq() != self.seen {
            self.current.copy_from(&loan)?;
            self.seen = loan.seq();
        }
        Ok(())
    }

    fn profile(&self) -> &NoiseProfile<F> {
        &self.current
    }

    fn reset(&mut self) {}
}

/// Removes steady noise, such as hiss or hum, from a signal.
///
/// The sound is processed in overlapping pieces (see
/// [Choosing the window and hop](crate::PitchShifter#choosing-the-window-and-hop)). In each piece,
/// every frequency is turned down by how much of it is noise.
///
/// # What you choose
///
/// The **noise** comes from one of two places:
///
/// - [`new`](Self::new) takes a [`NoiseProfile`]: how loud the noise is at each frequency, measured
///   from a stretch of noise alone with a [`NoiseAverager`](crate::NoiseAverager). Replace it while
///   playing through [`DenoiserControls::profile`].
/// - [`tracking`](Self::tracking) follows the noise in the input itself.
///
/// The **rule** turns noise into gains:
///
/// - [`SpectralSubtraction`](crate::SpectralSubtraction) takes the noise off each frequency. It is
///   the simplest, and can leave a warbling residue.
/// - [`Wiener`](crate::Wiener) and [`LogSpectralAmplitude`](crate::LogSpectralAmplitude) smooth
///   over time, which sounds more natural.
///
/// A rule's settings are knobs: [`SubtractionControls`](crate::SubtractionControls) or
/// [`SmoothedControls`](crate::SmoothedControls). One gain serves every channel, so a stereo image
/// stays put.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to the constructor |
/// | audio input 1 | control input of the rule's first setting, mono: added to it |
/// | audio input 2 | floor control input, mono: added to the floor |
/// | audio output 0 | the result, with the signal's channels |
///
/// The knobs are read as [Changing a control](crate#changing-a-control) says.
///
/// # Latency, tail and idle
///
/// The latency is the window. After the input falls silent the output ends within two windows,
/// and the node rests. The next sound starts afresh, so a tracking node learns the noise again. A
/// NaN or infinity in the input reads as 0.
///
/// # Examples
///
/// The "noise" here is everything above 4.7 kHz, so a 6 kHz whine is removed and a 1.5 kHz tone
/// kept. The node runs alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_spectral::{
///     Bin, ColumnCount, Denoiser, HopSize, NoiseProfile, OverSubtraction, SpectralFloor,
///     SpectralSubtraction, Spectrum, WindowLength,
/// };
/// use tutti_units::Samples;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::Frame;
///
/// // 513 frequencies, 46.875 Hz apart: loud noise from number 100 up.
/// let magnitudes: Vec<f32> = (0..513).map(|bin| if bin < 100 { 0.0 } else { 1e6 }).collect();
/// let noise = NoiseProfile::from_magnitudes(Spectrum::<f32, Bin>::new(&magnitudes))?;
/// // Take the noise off once, and leave nothing under it.
/// let rule = SpectralSubtraction::new(
///     OverSubtraction::new(1.0).ok_or("factor")?,
///     SpectralFloor::new(0.0).ok_or("floor")?,
/// );
/// let window = WindowLength::new(Samples::new(1_024)).ok_or("window")?;
/// let hop = HopSize::new(Samples::new(256)).ok_or("hop")?;
/// let (mut denoiser, _controls) =
///     Denoiser::new(ChannelMap::MONO, window, hop, rule, noise)?;
///
/// let mut rig = NodeRig::prepare(&mut denoiser, RenderConfig::default()).map_err(|e| e.to_string())?;
/// assert_eq!(rig.declaration().latency().get(), Samples::new(1_024));
/// let [signal, _amount, _floor] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// let tone = |hz: f32, n: usize| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin();
/// let mut heard = Vec::new();
/// for block in 0..8usize {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0)[..512].iter_mut().enumerate() {
///         *x = tone(1_500.0, block * 512 + i) + tone(6_000.0, block * 512 + i);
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
/// // Past the start, only the 1.5 kHz tone is left, one window late.
/// for n in 2_048..4_096 {
///     assert!((heard[n] - tone(1_500.0, n - 1_024)).abs() < 0.001);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Denoiser<F, R: TunedRule, N = ProfileCell<F>> {
    map: ChannelMap,
    window: WindowLength,
    hop: HopSize,
    rule: R,
    cells: R::Cells,
    noise: N,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + FftFloat, R: TunedRule, N: NoiseSetting<F>> Denoiser<F, R, N> {
    /// The bins of the window's frames, with the geometry and the rule checked against them.
    fn checked(
        window: WindowLength,
        hop: HopSize,
        rule: &R,
    ) -> Result<ColumnCount<Bin>, DenoiserError> {
        let bins = cola(SampleRate::HZ_48000, window, hop)?.geometry().bins();
        // The rule says nothing of its bins: a silent frame of the window's asks it.
        let silent = vec![F::ZERO; bins.get()];
        let mut gains = silent.clone();
        rule.clone().gains(
            Spectrum::new(&silent),
            Spectrum::new(&silent),
            SpectrumMut::new(&mut gains),
        )?;
        Ok(bins)
    }

    /// The node, and the cells that move its rule.
    fn build(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        rule: R,
        noise: N,
    ) -> (Self, R::Cells) {
        let cells = rule.cells();
        let node = Self {
            map,
            window,
            hop,
            rule,
            cells: cells.clone(),
            noise,
            float: PhantomData,
        };
        (node, cells)
    }
}

impl<F: Float + FftFloat, R: TunedRule> Denoiser<F, R> {
    /// Creates a denoiser that compares against `profile`, and its controls: the knobs of its rule,
    /// and the profile, to replace it.
    ///
    /// `map` is the channels of the signal, and `window` and `hop` the pieces it is processed in.
    ///
    /// # Errors
    ///
    /// Returns [`DenoiserError::Geometry`] if the hop is not a quarter of the window or that
    /// divided by a whole number. Returns [`DenoiserError::Bins`] if `rule` or `profile` is not for
    /// the window's `window / 2 + 1` frequencies.
    ///
    /// # Examples
    ///
    /// See [`Denoiser`] and [`ProfileCell::publish`].
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        rule: R,
        profile: NoiseProfile<F>,
    ) -> Result<(Self, DenoiserControls<F, R>), DenoiserError> {
        let bins = Self::checked(window, hop, &rule)?;
        check_bins(bins, profile.bins())?;
        let profile = ProfileCell {
            bins,
            publisher: Publisher::new(profile),
        };
        let (node, rule) = Self::build(map, window, hop, rule, profile.clone());
        Ok((node, DenoiserControls { rule, profile }))
    }
}

impl<F: Float + FftFloat, R: TunedRule> Denoiser<F, R, SearchWindow> {
    /// Creates a denoiser that follows the noise of its input, with the knobs of its rule.
    ///
    /// It takes the quietest level of each frequency over the last stretch of `search` to be the
    /// noise. The default [`SearchWindow`] suits speech with pauses.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_spectral::{
    ///     Bin, ColumnCount, Denoiser, HopSize, SearchWindow, Smoothing, SpectralFloor, Wiener,
    ///     WindowLength,
    /// };
    /// use tutti_units::Samples;
    ///
    /// let window = WindowLength::new(Samples::new(1_024)).ok_or("window")?;
    /// let hop = HopSize::new(Samples::new(256)).ok_or("hop")?;
    /// let (_node, knobs) = Denoiser::<f32, _, _>::tracking(
    ///     ChannelMap::STEREO,
    ///     window,
    ///     hop,
    ///     // 513 frequencies, smoothed by 0.98, over a floor of 0.1.
    ///     Wiener::new(
    ///         ColumnCount::<Bin>::new(513),
    ///         Smoothing::new(0.98).ok_or("smoothing")?,
    ///         SpectralFloor::new(0.1).ok_or("floor")?,
    ///     ),
    ///     SearchWindow::default(),
    /// )?;
    /// let _floor = knobs.floor.load();
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn tracking(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        rule: R,
        search: SearchWindow,
    ) -> Result<(Self, R::Cells), DenoiserError> {
        Self::checked(window, hop, &rule)?;
        Ok(Self::build(map, window, hop, rule, search))
    }
}

struct DenoiserEngine<F: Float + FftFloat, R: TunedRule, S: NoiseSource<F>> {
    denoiser: dsp::Denoiser<F, R, S>,
    wired: R::Wired,
}

impl<F, R, S> Engine<F> for DenoiserEngine<F, R, S>
where
    F: Float + FftFloat,
    R: TunedRule,
    S: NoiseSource<F> + Send + 'static,
{
    fn restart(&mut self) {
        self.denoiser.restart();
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        self.denoiser.rule_mut().aim(&mut self.wired, at);
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        R::is_silent(&self.wired, inputs)
    }

    fn process(&mut self, input: Planes<'_, F>, mut output: PlanesMut<'_, F>) {
        if self.denoiser.process(input, output.reborrow()).is_err() {
            output.silence();
        }
    }
}

impl<F, R, N> Node<F> for Denoiser<F, R, N>
where
    F: Float + FftFloat,
    R: TunedRule,
    N: NoiseSetting<F>,
{
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let frame_period = Seconds::new(self.hop.get().get() as f64 / config.sample_rate().get());
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let wired = R::wire(&self.cells, &mut ports);
        let out = ports.audio_output(self.map);
        let width = self.map.channels();
        let source = self
            .noise
            .source(geometry.geometry().bins(), frame_period, cx);
        let denoiser = dsp::Denoiser::<F, R, _>::new(width, geometry, self.rule.clone(), source)
            .map_err(PrepareError::failed)?;
        let latency = denoiser.latency();
        ports.set_latency(latency);
        let ring = ring(latency, denoiser.tail(Idle::FLOOR));
        let processor = Streamed::new(
            DenoiserEngine { denoiser, wired },
            vec![(signal, width.count())],
            vec![(out, width.count())],
            ring,
            config.max_block().get(),
        )
        .ok_or_else(|| PrepareError::failed("too many channels"))?;
        Ok(ports.finish(processor))
    }
}
