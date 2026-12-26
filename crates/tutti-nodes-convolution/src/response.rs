//! The impulse responses the convolution nodes take, built on the control side, and what a node's
//! processor asks of one.

use sealed::{Convolves, Limits};
use std::sync::Arc;
use tutti_buffers::{Block, ChannelCount, Float, Planes, PlanesMut, Sample};
use tutti_dsp_fir::{
    ConvolveError, Convolver, ConvolverShape, FftFloat, MatrixConvolver, MatrixResponse,
    MatrixResponseError, PartitionedResponse, PartitionedResponseError, ResponseRefused,
};
use tutti_units::{Db, Latency, SampleRate, Samples, Tail};

/// How the first piece of a response is computed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Head {
    /// Sample by sample, so the convolution adds no delay.
    ///
    /// It costs one piece's worth of multiplications for every frame, on each path.
    #[default]
    Direct,
    /// Through the fast transform like the rest, which delays the sound by one piece.
    Latent,
}

/// How a response is cut into pieces for the fast convolution.
///
/// The default is pieces of 512 frames with a [`Head::Direct`], so no delay. Smaller pieces respond
/// sooner with [`Head::Latent`].
///
/// # Examples
///
/// The same response with no delay, and with a delay of one piece:
///
/// ```
/// use tutti_buffers::Planes;
/// use tutti_nodes_convolution::{Head, ImpulseResponse, Partitioning};
/// use tutti_units::{SampleRate, Samples};
///
/// let taps = [1.0f32];
/// let planes = Planes::mono(&taps);
/// let rate = SampleRate::HZ_48000;
///
/// let direct = ImpulseResponse::<f32>::new(&planes, rate, Partitioning::default())?;
/// assert_eq!(direct.latency().get(), Samples::ZERO);
///
/// let mut cut = Partitioning::default();
/// cut.head = Head::Latent;
/// let latent = ImpulseResponse::<f32>::new(&planes, rate, cut)?;
/// assert_eq!(latent.latency().get(), Samples::new(512));
/// # Ok::<(), tutti_nodes_convolution::ResponseError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Partitioning {
    /// The number of frames of one piece.
    pub partition: Samples,
    /// How the first piece is computed.
    pub head: Head,
}

impl Default for Partitioning {
    fn default() -> Self {
        Self {
            partition: Samples::new(512),
            head: Head::Direct,
        }
    }
}

/// Why a response could not be built, or a node could not be made for it.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ResponseError {
    /// The taps have no channel.
    #[error("the impulse response has no channel")]
    NoChannels,
    /// The taps cannot be transformed: no frames, a tap that is not finite, or a piece size out of
    /// range.
    #[error(transparent)]
    Partitioned(#[from] PartitionedResponseError),
    /// The channels of taps do not form a matrix of the given inputs and outputs.
    #[error(transparent)]
    Matrix(#[from] MatrixResponseError),
    /// The response does not fit the node: its width, or its latency.
    #[error(transparent)]
    Refused(#[from] ResponseRefused),
    /// The latency is larger than [`Latency::MAX`].
    #[error("the latency is past the largest a node can declare")]
    Latency,
}

/// An impulse response ready to convolve with: one for every channel of a node, or one each.
///
/// It is built from taps and the sample rate they were made at. A node in a graph at another rate
/// refuses it.
///
/// # Examples
///
/// A guitar cabinet's response, one channel shared by all:
///
/// ```
/// use tutti_buffers::{ChannelCount, Planes};
/// use tutti_nodes_convolution::{ImpulseResponse, Partitioning};
/// use tutti_units::{SampleRate, Samples};
///
/// let taps = [1.0f32, -0.3, 0.1];
/// let cabinet = ImpulseResponse::<f32>::new(
///     &Planes::mono(&taps),
///     SampleRate::HZ_48000,
///     Partitioning::default(),
/// )?;
/// assert_eq!(cabinet.len(), Samples::new(3));
/// assert_eq!(cabinet.channels(), ChannelCount::MONO);
/// # Ok::<(), tutti_nodes_convolution::ResponseError>(())
/// ```
///
/// # Latency
///
/// A node's latency is the delay of the convolution, plus the frames of the taps that you declare
/// with [`with_delay`](Self::with_delay). Declare the delay a filter design builds in, such as the
/// centre of a linear-phase filter. Do not declare a delay you want to hear, such as a reverb's
/// pre-delay.
#[derive(Debug)]
pub struct ImpulseResponse<F: Float + FftFloat> {
    /// One path that every channel reads, or one per channel.
    paths: Box<[Arc<PartitionedResponse<F>>]>,
    delay: Samples,
}

impl<F: Float + FftFloat> ImpulseResponse<F> {
    /// Creates the response of `taps`, made at `rate` and cut as `cut` says.
    ///
    /// One channel of taps is shared by every channel of a node; more are one for each. This
    /// allocates and transforms, so call it off the audio thread. See [`ImpulseResponse`] for an
    /// example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::NoChannels`] if `taps` has no channel. Returns
    /// [`ResponseError::Partitioned`] if there are no frames, a tap is NaN or infinite, or the
    /// piece size is zero or too large.
    pub fn new<S: Sample>(
        taps: &Planes<'_, S>,
        rate: SampleRate,
        cut: Partitioning,
    ) -> Result<Self, ResponseError> {
        if taps.channels() == ChannelCount::EMPTY {
            return Err(ResponseError::NoChannels);
        }
        Ok(Self {
            paths: paths(taps, rate, cut)?,
            delay: Samples::ZERO,
        })
    }

    /// Declares the first `delay` frames of the taps as latency, without changing the sound.
    ///
    /// The graph then lines other signals up with this one.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Latency`] if the total would be larger than [`Latency::MAX`].
    ///
    /// # Examples
    ///
    /// An equalizer of linear phase, whose centre is latency:
    ///
    /// ```
    /// use tutti_buffers::Planes;
    /// use tutti_dsp_fir::{FirDesign, FirResponse};
    /// use tutti_nodes_convolution::{ImpulseResponse, Partitioning};
    /// use tutti_units::{Hz, SampleRate};
    ///
    /// let design = FirDesign::new(
    ///     FirResponse::LowPass { cutoff: Hz::new(4_000.0) },
    ///     Hz::new(1_000.0), // the width of the transition
    /// );
    /// let fir = design.design(SampleRate::HZ_48000)?;
    /// let eq = ImpulseResponse::<f32>::new(
    ///     &Planes::mono(fir.taps()),
    ///     SampleRate::HZ_48000,
    ///     Partitioning::default(),
    /// )?
    /// .with_delay(fir.delay())?;
    /// assert_eq!(eq.latency().get(), fir.delay());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn with_delay(mut self, delay: Samples) -> Result<Self, ResponseError> {
        self.delay = delay;
        declared_latency(self.paths[0].latency(), delay)
            .ok_or(ResponseError::Latency)
            .map(|_| self)
    }

    /// Returns the number of channels of taps.
    #[must_use]
    pub fn channels(&self) -> ChannelCount {
        ChannelCount::clamped(self.paths.len())
    }

    /// Returns the sample rate the taps were made at.
    #[must_use]
    pub fn sample_rate(&self) -> SampleRate {
        self.paths[0].sample_rate()
    }

    /// Returns the length of the longest channel.
    #[must_use]
    pub fn len(&self) -> Samples {
        self.paths
            .iter()
            .fold(Samples::ZERO, |len, path| len.max(path.len()))
    }

    /// Returns `false`: a response always has frames.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Returns the latency of a node with this response (see [Latency](Self#latency)).
    #[must_use]
    pub fn latency(&self) -> Latency {
        declared_latency(self.paths[0].latency(), self.delay).unwrap_or(Latency::MAX)
    }

    /// Returns how long the response rings, until it is `floor` below the input's peak.
    ///
    /// The convolution's delay is included.
    ///
    /// # Examples
    ///
    /// A response of three taps rings for two frames after the input stops:
    ///
    /// ```
    /// use tutti_buffers::Planes;
    /// use tutti_nodes_convolution::{ImpulseResponse, Partitioning};
    /// use tutti_units::{Db, SampleRate, Samples, Tail};
    ///
    /// let taps = [1.0f32, 0.0, 0.5];
    /// let response = ImpulseResponse::<f32>::new(
    ///     &Planes::mono(&taps),
    ///     SampleRate::HZ_48000,
    ///     Partitioning::default(),
    /// )?;
    /// assert_eq!(response.tail(Db::new(-120.0)), Tail::Finite(Samples::new(2)));
    /// # Ok::<(), tutti_nodes_convolution::ResponseError>(())
    /// ```
    #[must_use]
    pub fn tail(&self, floor: Db) -> Tail {
        self.paths
            .iter()
            .fold(Tail::None, |tail, path| tail.max(path.tail(floor)))
    }

    fn path(&self, channel: usize) -> &PartitionedResponse<F> {
        &self.paths[if self.paths.len() == 1 { 0 } else { channel }]
    }
}

/// An impulse response for every path from an input channel to an output channel.
///
/// Two inputs by two outputs is *true stereo*. The channels of the taps go input by input: the path
/// from input `i` to output `o` is channel `i * outputs + o`, so true stereo is left-to-left,
/// left-to-right, right-to-left, right-to-right. Latency works as for [`ImpulseResponse`].
///
/// # Examples
///
/// Filters that cancel the crosstalk of two loudspeakers. Here each ear also hears the far speaker
/// 3 frames late, at 0.7:
///
/// ```
/// use tutti_buffers::{ChannelCount, Planes};
/// use tutti_dsp_spatial::{CrosstalkDesign, CrosstalkFilters, HrtfMeasurement};
/// use tutti_nodes_convolution::{MatrixImpulseResponse, Partitioning};
/// use tutti_units::{Azimuth, Direction, Elevation, SampleRate, Samples};
///
/// let direction = |azimuth| Direction::new(Azimuth::new(azimuth), Elevation::default());
/// let (mut near, mut far) = ([0.0f64; 8], [0.0f64; 8]);
/// near[0] = 1.0;
/// far[3] = 0.7;
/// let left =
///     HrtfMeasurement { direction: direction(30.0), left: &near[..], right: &far[..] };
/// let right =
///     HrtfMeasurement { direction: direction(-30.0), left: &far[..], right: &near[..] };
/// let rate = SampleRate::HZ_48000;
/// let design = CrosstalkDesign::new(Samples::new(256));
/// let filters = CrosstalkFilters::design(&left, &right, rate, rate, &design)?;
///
/// let mut planes = Vec::new();
/// for (input, output) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
///     planes.extend_from_slice(filters.taps(input, output).ok_or("a missing path")?);
/// }
/// let canceller = MatrixImpulseResponse::<f32>::new(
///     ChannelCount::STEREO,
///     ChannelCount::STEREO,
///     &Planes::new(&planes, ChannelCount::clamped(4))?,
///     rate,
///     Partitioning::default(),
/// )?
/// .with_delay(filters.delay())?;
/// assert_eq!(canceller.latency().get(), filters.delay());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MatrixImpulseResponse<F: Float + FftFloat> {
    matrix: MatrixResponse<F>,
    delay: Samples,
}

impl<F: Float + FftFloat> MatrixImpulseResponse<F> {
    /// Creates the matrix of `taps`, `inputs * outputs` channels made at `rate` and cut as `cut`
    /// says.
    ///
    /// This allocates and transforms, so call it off the audio thread. See
    /// [`MatrixImpulseResponse`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Matrix`] if there is no input or output, or the number of channels
    /// of `taps` is not `inputs * outputs`. Returns [`ResponseError::Partitioned`] as
    /// [`ImpulseResponse::new`] does.
    pub fn new<S: Sample>(
        inputs: ChannelCount,
        outputs: ChannelCount,
        taps: &Planes<'_, S>,
        rate: SampleRate,
        cut: Partitioning,
    ) -> Result<Self, ResponseError> {
        let paths = paths(taps, rate, cut)?;
        Ok(Self {
            matrix: MatrixResponse::new(inputs, outputs, &paths)?,
            delay: Samples::ZERO,
        })
    }

    /// Declares the first `delay` frames of the taps as latency.
    ///
    /// It is used as [`ImpulseResponse::with_delay`] is, and has its example.
    ///
    /// # Errors
    ///
    /// Returns [`ResponseError::Latency`] if the total would be larger than [`Latency::MAX`].
    pub fn with_delay(mut self, delay: Samples) -> Result<Self, ResponseError> {
        self.delay = delay;
        declared_latency(self.matrix.latency(), delay)
            .ok_or(ResponseError::Latency)
            .map(|_| self)
    }

    /// Returns the number of input channels.
    #[must_use]
    pub fn inputs(&self) -> ChannelCount {
        self.matrix.inputs()
    }

    /// Returns the number of output channels.
    #[must_use]
    pub fn outputs(&self) -> ChannelCount {
        self.matrix.outputs()
    }

    /// Returns the sample rate the taps were made at.
    #[must_use]
    pub fn sample_rate(&self) -> SampleRate {
        self.matrix.sample_rate()
    }

    /// Returns the length of the longest path.
    #[must_use]
    pub fn len(&self) -> Samples {
        self.matrix.len()
    }

    /// Returns `false`: a response always has frames.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Returns the latency of a node with this response.
    #[must_use]
    pub fn latency(&self) -> Latency {
        declared_latency(self.matrix.latency(), self.delay).unwrap_or(Latency::MAX)
    }

    /// Returns how long the longest output rings, until it is `floor` below the input's peak.
    ///
    /// See [`ImpulseResponse::tail`] for an example.
    #[must_use]
    pub fn tail(&self, floor: Db) -> Tail {
        self.matrix.tail(floor)
    }
}

/// The latency of the convolver and the frames of the taps that are latency, together.
fn declared_latency(convolver: Latency, delay: Samples) -> Option<Latency> {
    convolver.checked_add(Latency::new(delay)?)
}

/// A transformed response for each plane of `taps`.
fn paths<F: Float + FftFloat, S: Sample>(
    taps: &Planes<'_, S>,
    rate: SampleRate,
    cut: Partitioning,
) -> Result<Box<[Arc<PartitionedResponse<F>>]>, PartitionedResponseError> {
    (0..taps.channels().count())
        .map(|c| {
            let plane = Planes::mono(taps.plane(c));
            let response = match cut.head {
                Head::Direct => PartitionedResponse::zero_latency(&plane, rate, cut.partition),
                Head::Latent => PartitionedResponse::new(&plane, rate, cut.partition),
            };
            response.map(Arc::new)
        })
        .collect()
}

/// A response a convolution node can play: [`ImpulseResponse`] or [`MatrixImpulseResponse`].
///
/// The trait is sealed, so no other type can implement it.
pub trait Response:
    sealed::Convolves<Self::Float> + Send + Sync + std::fmt::Debug + 'static
{
    /// The sample format of the graph the response is for.
    type Float: Float + FftFloat;
}

impl<F: Float + FftFloat> Response for ImpulseResponse<F> {
    type Float = F;
}

impl<F: Float + FftFloat> Response for MatrixImpulseResponse<F> {
    type Float = F;
}

/// What a processor asks of a response and of the dsp's runner over it.
pub(crate) mod sealed {
    use tutti_buffers::{Block, ChannelCount, Float};
    use tutti_dsp_fir::{ConvolveError, ConvolverShape, ResponseRefused};
    use tutti_units::{Db, Latency, SampleRate, Samples, Tail};

    /// What a node's runner was built for, so that the control side refuses a response before the
    /// audio thread sees it.
    #[derive(Clone, Copy, Debug)]
    pub struct Limits {
        pub(crate) shape: ConvolverShape,
        /// The channels the node is wide at its input.
        pub(crate) width: ChannelCount,
        /// The latency the node declares.
        pub(crate) latency: Latency,
    }

    pub trait Convolves<F: Float> {
        /// The dsp's state over responses of this kind.
        type Runner: Send + std::fmt::Debug;

        fn sample_rate(&self) -> SampleRate;
        fn declared_latency(&self) -> Latency;
        fn ring_out(&self, floor: Db) -> Tail;
        /// A silent runner on `self`, for a node `width` wide, with room for `longest` frames.
        fn runner(
            &self,
            width: ChannelCount,
            rate: SampleRate,
            longest: Samples,
        ) -> Result<(Self::Runner, ConvolverShape), ResponseRefused>;
        fn check(&self, limits: &Limits) -> Result<(), ResponseRefused>;
        fn is_on(&self, runner: &Self::Runner) -> bool;
        fn fade_to(
            &self,
            runner: &mut Self::Runner,
            frames: Samples,
        ) -> Result<(), ResponseRefused>;
        fn advance(
            &self,
            runner: &mut Self::Runner,
            outgoing: &Self,
            frames: Samples,
        ) -> Result<(), ConvolveError>;
        fn process(
            &self,
            runner: &mut Self::Runner,
            outgoing: &Self,
            block: &mut Block<'_, F>,
        ) -> Result<(), ConvolveError>;
        fn is_fading(runner: &Self::Runner) -> bool;
        fn reset(runner: &mut Self::Runner);
    }
}

/// The refusal of a response of `found` channels in a node `width` wide.
pub(crate) fn wrong_width(width: ChannelCount, found: ChannelCount) -> ResponseRefused {
    ResponseRefused::Channels {
        inputs: width,
        outputs: width,
        found_inputs: found,
        found_outputs: found,
    }
}

/// Refuses a response whose latency is not the node's, which a swap cannot move.
fn same_latency(limits: &Limits, found: Latency) -> Result<(), ResponseRefused> {
    if found != limits.latency {
        return Err(ResponseRefused::Latency {
            latency: limits.latency,
            found,
        });
    }
    Ok(())
}

/// A mono convolver for each channel: each has its own path of the response, or the shared one.
impl<F: Float + FftFloat> Convolves<F> for ImpulseResponse<F> {
    type Runner = Box<[Convolver<F>]>;

    fn sample_rate(&self) -> SampleRate {
        ImpulseResponse::sample_rate(self)
    }

    fn declared_latency(&self) -> Latency {
        self.latency()
    }

    fn ring_out(&self, floor: Db) -> Tail {
        self.tail(floor)
    }

    fn runner(
        &self,
        width: ChannelCount,
        rate: SampleRate,
        longest: Samples,
    ) -> Result<(Self::Runner, ConvolverShape), ResponseRefused> {
        if self.paths.len() != 1 && self.paths.len() != width.count() {
            return Err(wrong_width(width, self.channels()));
        }
        let longest = longest.max(self.len());
        let build = |c| Convolver::with_longest(ChannelCount::MONO, rate, self.path(c), longest);
        // A node of no width has no channel to run; its shape is still the response's.
        let shape = build(0)?.shape();
        let runner = (0..width.count()).map(build).collect::<Result<_, _>>()?;
        Ok((runner, shape))
    }

    fn check(&self, limits: &Limits) -> Result<(), ResponseRefused> {
        if self.paths.len() != 1 && self.paths.len() != limits.width.count() {
            return Err(wrong_width(limits.width, self.channels()));
        }
        for path in &self.paths {
            limits.shape.admits(path)?;
        }
        same_latency(limits, self.latency())
    }

    fn is_on(&self, runner: &Self::Runner) -> bool {
        runner
            .iter()
            .enumerate()
            .all(|(c, convolver)| convolver.is_on(self.path(c)))
    }

    fn fade_to(&self, runner: &mut Self::Runner, frames: Samples) -> Result<(), ResponseRefused> {
        for (c, convolver) in runner.iter_mut().enumerate() {
            convolver.fade_to(self.path(c), frames)?;
        }
        Ok(())
    }

    fn advance(
        &self,
        runner: &mut Self::Runner,
        outgoing: &Self,
        frames: Samples,
    ) -> Result<(), ConvolveError> {
        for (c, convolver) in runner.iter_mut().enumerate() {
            convolver.advance((outgoing.path(c), self.path(c)), frames)?;
        }
        Ok(())
    }

    fn process(
        &self,
        runner: &mut Self::Runner,
        outgoing: &Self,
        block: &mut Block<'_, F>,
    ) -> Result<(), ConvolveError> {
        let width = ChannelCount::clamped(runner.len());
        block.check_channels(width, width)?;
        let (input, mut output) = block.split();
        for (c, convolver) in runner.iter_mut().enumerate() {
            // The two planes of one block are of its length, so the pair is one.
            if let Ok(mut one) = Block::new(
                Planes::mono(input.plane(c)),
                PlanesMut::mono(output.plane_mut(c)),
            ) {
                convolver.process((outgoing.path(c), self.path(c)), &mut one)?;
            }
        }
        Ok(())
    }

    fn is_fading(runner: &Self::Runner) -> bool {
        runner.iter().any(Convolver::is_fading)
    }

    fn reset(runner: &mut Self::Runner) {
        runner.iter_mut().for_each(Convolver::reset);
    }
}

impl<F: Float + FftFloat> Convolves<F> for MatrixImpulseResponse<F> {
    type Runner = MatrixConvolver<F>;

    fn sample_rate(&self) -> SampleRate {
        MatrixImpulseResponse::sample_rate(self)
    }

    fn declared_latency(&self) -> Latency {
        self.latency()
    }

    fn ring_out(&self, floor: Db) -> Tail {
        self.tail(floor)
    }

    fn runner(
        &self,
        width: ChannelCount,
        rate: SampleRate,
        longest: Samples,
    ) -> Result<(Self::Runner, ConvolverShape), ResponseRefused> {
        if width != self.inputs() {
            return Err(wrong_width(width, self.inputs()));
        }
        let runner = MatrixConvolver::with_longest(rate, &self.matrix, longest)?;
        let shape = runner.shape();
        Ok((runner, shape))
    }

    fn check(&self, limits: &Limits) -> Result<(), ResponseRefused> {
        limits.shape.admits_matrix(&self.matrix)?;
        same_latency(limits, self.latency())
    }

    fn is_on(&self, runner: &Self::Runner) -> bool {
        runner.is_on(&self.matrix)
    }

    fn fade_to(&self, runner: &mut Self::Runner, frames: Samples) -> Result<(), ResponseRefused> {
        runner.fade_to(&self.matrix, frames)
    }

    fn advance(
        &self,
        runner: &mut Self::Runner,
        outgoing: &Self,
        frames: Samples,
    ) -> Result<(), ConvolveError> {
        runner.advance((&outgoing.matrix, &self.matrix), frames)
    }

    fn process(
        &self,
        runner: &mut Self::Runner,
        outgoing: &Self,
        block: &mut Block<'_, F>,
    ) -> Result<(), ConvolveError> {
        runner.process((&outgoing.matrix, &self.matrix), block)
    }

    fn is_fading(runner: &Self::Runner) -> bool {
        runner.is_fading()
    }

    fn reset(runner: &mut Self::Runner) {
        runner.reset();
    }
}
