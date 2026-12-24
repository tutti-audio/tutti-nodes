//! The spectral denoiser node.

use crate::geometry::cola;
use crate::rule::TunedRule;
use crate::stream::{Engine, Streamed, ring};
use arc_lend::{Publisher, Reader};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_spectral_mask::{
    self as dsp, MaskError, MinimumStatistics, NoiseProfile, NoiseSource, SearchWindow,
};
use tutti_dsp_stft::{FftFloat, HopSize, StftError, WindowLength};
use tutti_graph_node::{
    AudioInputs, Cells, Declaration, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::Ports;
use tutti_spectrum::{Bin, ColumnCount, GridError, Spectrum, SpectrumMut};
use tutti_units::{SampleRate, Seconds};

/// Why a [`Denoiser`] was not built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DenoiserError {
    /// The window and hop give no transform.
    #[error(transparent)]
    Geometry(#[from] StftError),
    /// The profile or the rule is not of the bins of the window.
    #[error(transparent)]
    Bins(#[from] MaskError),
}

/// The noise profile of a [`Denoiser`], as an app replaces it; clones share the profile.
///
/// The denoiser takes a published profile at the next analysis frame.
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
    /// Makes `profile` the noise. It allocates and frees: not for the audio thread.
    ///
    /// # Errors
    ///
    /// [`MaskError::Shape`] when `profile` is not the bins of the window; the noise stays.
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

/// Where a [`Denoiser`] takes the noise from: a [`ProfileCell`], or the [`SearchWindow`] of a
/// [`MinimumStatistics`] tracker, which follows the noise of the input itself.
pub trait NoiseSetting<F: Float + FftFloat>: sealed::Sealed + Clone + Send + 'static {
    /// The dsp's noise source.
    type Source: NoiseSource<F> + Send + 'static;

    /// A source of `bins` bins whose frames are `frame_period` apart.
    #[doc(hidden)]
    fn source(&self, bins: ColumnCount<Bin>, frame_period: Seconds) -> Self::Source;

    /// Names the cell a source reads, if it reads one.
    #[doc(hidden)]
    fn collect(&self, cells: &mut Cells<'_>);
}

impl<F: Float + FftFloat> NoiseSetting<F> for ProfileCell<F> {
    type Source = PublishedProfile<F>;

    fn source(&self, bins: ColumnCount<Bin>, _frame_period: Seconds) -> Self::Source {
        let mut reader = self.publisher.reader();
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

    fn collect(&self, cells: &mut Cells<'_>) {
        cells.add(&self.publisher);
    }
}

impl<F: Float + FftFloat> NoiseSetting<F> for SearchWindow {
    type Source = MinimumStatistics<F>;

    fn source(&self, bins: ColumnCount<Bin>, frame_period: Seconds) -> Self::Source {
        MinimumStatistics::new(bins, *self, frame_period)
    }

    fn collect(&self, _cells: &mut Cells<'_>) {
        // The tracker reads the input alone.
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

/// A spectral denoiser over `tutti_dsp_spectral_mask::Denoiser`: every bin of a frame scaled by the
/// gain a [`GainRule`](crate::GainRule) gives it against the noise.
///
/// The rule is a value of the dsp's: [`SpectralSubtraction`](crate::SpectralSubtraction),
/// [`Wiener`](crate::Wiener) or [`LogSpectralAmplitude`](crate::LogSpectralAmplitude) (a
/// [`TunedRule`]). Its settings are controls, which the node starts at the rule's and gives in the
/// ranges of the dsp: [`SubtractionControls`](crate::SubtractionControls) or
/// [`SmoothedControls`](crate::SmoothedControls). The noise is `N`: a profile the app
/// captured and can replace while the node plays ([`new`](Self::new)), or a tracker that follows
/// the noise of the input ([`tracking`](Self::tracking)). One gain serves every channel, from the
/// mean of their magnitudes, so a stereo image stays.
///
/// # Ports
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to the constructor;
/// 2. audio input 1: the control input of the rule's first setting (the over-subtraction, or the
///    smoothing), mono, added to it;
/// 3. audio input 2: the floor control input, mono, added to the floor;
/// 4. audio output 0: the denoised signal, of the signal's map.
///
/// # Controls
///
/// The rule's controls are read at every frame that is a multiple of 16 counted from frame 0 of
/// the graph's outputs, and apply from the next analysis frame.
///
/// # Latency, tail and idle
///
/// The latency is the window. After the last nonzero input the output ends within the latency and
/// the dsp's tail (a window less one frame). The node then writes zeros and reports idle. The next
/// nonzero input starts the stream again from silence at its frame: a tracker learns the noise
/// anew. A sample of the input that is not finite reads as 0.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_spectral::{
///     Bin, ColumnCount, Denoiser, HopSize, NoiseProfile, SpectralFloor, SpectralSubtraction,
///     WindowLength,
/// };
/// use tutti_units::Samples;
///
/// let (mut denoiser, controls, profile) = Denoiser::new(
///     ChannelMap::MONO,
///     WindowLength::new(Samples::new(1_024)).unwrap(),
///     HopSize::new(Samples::new(256)).unwrap(),
///     SpectralSubtraction::default(),
///     NoiseProfile::<f32>::silent(ColumnCount::<Bin>::new(513)),
/// )?;
/// controls.floor.store(SpectralFloor::new(0.1).unwrap());
/// let (declaration, _processor) = denoiser.prepare(&RenderConfig::default()).unwrap();
/// assert_eq!(declaration.latency().get(), Samples::new(1_024));
/// // Noise captured later, with a `NoiseAverager`, replaces it.
/// profile.publish(NoiseProfile::silent(ColumnCount::<Bin>::new(513)))?;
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
    /// A denoiser of `map` with a Hann window of `window` frames advanced by `hop`, by `rule`,
    /// against `profile`, the cells that move the rule and the cell that replaces the profile.
    ///
    /// # Errors
    ///
    /// [`DenoiserError::Geometry`] when the squared window does not overlap-add to a constant at
    /// that hop, and [`DenoiserError::Bins`] when `rule` or `profile` is not of the window's
    /// `window / 2 + 1` bins.
    pub fn new(
        map: ChannelMap,
        window: WindowLength,
        hop: HopSize,
        rule: R,
        profile: NoiseProfile<F>,
    ) -> Result<(Self, R::Cells, ProfileCell<F>), DenoiserError> {
        let bins = Self::checked(window, hop, &rule)?;
        check_bins(bins, profile.bins())?;
        let cell = ProfileCell {
            bins,
            publisher: Publisher::new(profile),
        };
        let (node, controls) = Self::build(map, window, hop, rule, cell.clone());
        Ok((node, controls, cell))
    }
}

impl<F: Float + FftFloat, R: TunedRule> Denoiser<F, R, SearchWindow> {
    /// A denoiser as [`new`](Self::new) builds one, whose noise is tracked over `search` from the
    /// input itself.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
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
    fn reset(&mut self) {
        self.denoiser.reset();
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let geometry =
            cola(config.sample_rate(), self.window, self.hop).map_err(PrepareError::failed)?;
        let frame_period = Seconds::new(self.hop.get().get() as f64 / config.sample_rate().get());
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let wired = R::wire(&self.cells, &mut ports);
        let out = ports.audio_output(self.map);
        let width = self.map.channels();
        let source = self.noise.source(geometry.geometry().bins(), frame_period);
        let denoiser = dsp::Denoiser::<F, R, _>::new(width, geometry, self.rule.clone(), source)
            .map_err(PrepareError::failed)?;
        let latency = denoiser.latency();
        ports.set_latency(latency);
        let ring = ring(latency, denoiser.tail());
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

    fn collect(&self, cells: &mut Cells<'_>) {
        self.noise.collect(cells);
    }
}
