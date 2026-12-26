//! The inlet that follows its producer's clock.

use crate::controller::{ClockRatio, FillController, LoopBandwidth};
use crate::error::InletError;
use crate::position::{InletPosition, InletPositions};
use crate::ring::{Home, InletWriter, Loan, RingEnd, pop_into, ring};
use rubato::{
    Adjustable, Async, FixedAsync, Resampler, Resizable, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use tutti_buffers::{ChannelMap, Float, PlanesBuf};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::{Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge};
use tutti_units::{Losses, SampleRate, SampleSpan, Samples};

/// The length of the sinc the resampler interpolates with, in taps.
const SINC_LEN: usize = 64;

/// The delay of the [`FollowingInlet`]'s resampler, 31 frames.
pub const OUTPUT_DELAY: Samples = Samples::new(SINC_LEN / 2 - 1);

/// What a [`FollowingInlet`] is doing, read from any thread without waiting.
///
/// Clones read the same inlet.
///
/// # Examples
///
/// Before the node has run:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_inlet::{ClockRatio, FollowingInlet};
/// use tutti_units::{SampleRate, Samples};
///
/// let (_node, _writer, readings) = FollowingInlet::<f32>::new(
///     ChannelMap::MONO,
///     Samples::new(4096),
///     SampleRate::HZ_48000,
///     Samples::new(1024),
/// );
/// assert_eq!(readings.ratio(), ClockRatio::UNITY);
/// assert_eq!(readings.fill(), Samples::ZERO);
/// // The target fill plus the resampler's delay.
/// assert_eq!(readings.lead(), Samples::new(1024 + 31));
/// ```
#[derive(Clone, Debug)]
pub struct FollowReadings {
    ratio: Gauge<ClockRatio>,
    fill: Gauge<u64>,
    losses: Counter<Losses>,
    lead: Gauge<u64>,
    positions: InletPositions,
}

impl FollowReadings {
    /// Returns the reader of which written frame was played at which output frame.
    ///
    /// It is the same as [`InletWriter::positions`].
    #[must_use]
    pub fn positions(&self) -> InletPositions {
        self.positions.clone()
    }

    /// Returns the speed the last block read the queue at, 1 before the first.
    ///
    /// Once the loop has found the producer's clock, the distance from 1 is its drift, which
    /// [`ClockRatio::to_ppm`] gives in parts per million.
    #[must_use]
    pub fn ratio(&self) -> ClockRatio {
        self.ratio.get()
    }

    /// Returns the number of frames that were queued when the last block began, zero before the
    /// first.
    ///
    /// In the block where playing starts it is the target, after older frames are dropped.
    #[must_use]
    pub fn fill(&self) -> Samples {
        Samples::new(usize::try_from(self.fill.get()).unwrap_or(usize::MAX))
    }

    /// Returns how many frames were played as silence because the queue had run out.
    ///
    /// It counts from the block that ran out until the inlet plays again, only grows, and is not
    /// reset by reading it. It is the same count as [`InletWriter::losses`].
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }

    /// Returns about how far behind the producer the output plays, in frames.
    ///
    /// It is the fill the loop keeps plus the resampler's [`OUTPUT_DELAY`]. The distance at the
    /// start of any one block is within one write and one sound-card callback of it.
    ///
    /// The graph does not compensate for this delay: the node declares no latency.
    #[must_use]
    pub fn lead(&self) -> Samples {
        Samples::new(usize::try_from(self.lead.get()).unwrap_or(usize::MAX))
    }
}

/// Plays the samples of a producer whose clock drifts, without gaps or repeats.
///
/// Two devices never count samples at quite the same speed, so a plain [`Inlet`](crate::Inlet)
/// between them slowly fills up or runs out. This one resamples: it plays very slightly faster or
/// slower, steered by how full its queue is, so the queue stays near a chosen fill, the *target*.
///
/// It corrects drift only, at most 1000 ppm either way. The producer must write at the graph's
/// nominal sample rate.
///
/// # Choosing the target and capacity
///
/// The target is what protects against gaps. It must cover one write of the producer, plus all the
/// frames one callback of your sound card asks the graph for (all the blocks it renders before the
/// producer can write again), plus what the drift adds in a second (48 frames at 1000 ppm and
/// 48 kHz). A target smaller than one block reads is raised to that.
///
/// The queue's capacity must hold the target, the resampler's window and one largest block. A
/// smaller queue is refused with [`InletError::RingTooSmall`], which says the size needed. Leave
/// room for one write above the target too, or the queue may never reach it.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio output 0 | the samples, with the channels given to [`new`](Self::new) |
///
/// # Latency, tail and idle
///
/// The node declares no latency, since it has no input to line up with, and it has no tail. The
/// output plays behind the producer by about [`FollowReadings::lead`]. It never rests.
///
/// # Examples
///
/// A producer and a graph that agree on the speed. The samples come out unchanged, the lead later.
/// The node runs alone here, without a graph:
///
/// ```
/// use tutti_buffers::{ChannelMap, Interleaved};
/// use tutti_nodes_inlet::{ClockRatio, FollowingInlet};
/// use tutti_units::{SampleRate, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::Frame;
///
/// let (mut inlet, mut writer, readings) = FollowingInlet::<f32>::new(
///     ChannelMap::MONO,
///     Samples::new(8192),
///     SampleRate::HZ_48000,
///     Samples::new(1024), // the target
/// );
/// let mut rig = NodeRig::prepare(&mut inlet, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
///
/// // A steady level of 0.5: first fill the queue, then write and play block by block.
/// writer.push(Interleaved::mono(&[0.5; 1024]))?;
/// for block in 0..100u64 {
///     writer.push(Interleaved::mono(&[0.5; 64]))?;
/// #     let start = OutputFrame::new(Frame::new(block * 64), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(64), start)?;
/// }
///
/// assert_eq!(readings.ratio(), ClockRatio::UNITY);
/// assert_eq!(readings.losses().lost, 0);
/// assert!((rig.audio_output(out).plane(0)[0] - 0.5).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A producer whose clock is fast by 500 ppm writes one extra frame every 2000. The inlet reads
/// faster to match, so on average the ratio is its drift and nothing is lost:
///
/// ```
/// # use tutti_buffers::{ChannelMap, Interleaved};
/// # use tutti_nodes_inlet::FollowingInlet;
/// # use tutti_units::{Frame, SampleRate, Samples};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # let (mut inlet, mut writer, readings) = FollowingInlet::<f32>::new(
/// #     ChannelMap::MONO,
/// #     Samples::new(8192),
/// #     SampleRate::HZ_48000,
/// #     Samples::new(1024),
/// # );
/// # let mut rig = NodeRig::prepare(&mut inlet, RenderConfig::default())?;
/// // As above, but the producer writes 1.0005 frames for each one played.
/// writer.push(Interleaved::mono(&[0.0; 1024]))?;
/// let (mut written, mut ppm) = (0u64, 0.0);
/// let blocks = 45_000u64; // one minute of blocks of 64 frames at 48 kHz
/// for block in 0..blocks {
///     let due = (block + 1) * 64 * 2001 / 2000;
///     writer.push(Interleaved::mono(&[0.0; 65][..(due - written) as usize]))?;
///     written = due;
/// #     let start = OutputFrame::new(Frame::new(block * 64), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(64), start)?;
///     // Average the second half, after the loop has found the drift.
///     if block >= blocks / 2 {
///         ppm += readings.ratio().to_ppm() / (blocks / 2) as f64;
///     }
/// }
///
/// assert!((ppm - 500.0).abs() < 50.0, "{ppm}");
/// assert_eq!(readings.losses().lost, 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Starting
///
/// The node is silent until the queue holds the target, plus one frame the resampler reads ahead.
/// It then drops anything older and plays, so it starts exactly the target behind the newest
/// frame. Silence before the first start, and the frames dropped, are not losses. A producer that
/// never reaches the target is never played.
///
/// For the first second it plays without steering. The average fill of that second is what it
/// keeps from then on, so the delay stays where the start put it. That average is under the target
/// by about half a write and half a callback, which is why the target covers both.
///
/// # Running out
///
/// When a block finds too few frames, it plays them and then silence. The node then waits for the
/// target again, as at the start, so a producer that stalls is heard as one gap. Every frame of
/// silence from there to the restart counts as lost. The resampler starts empty, so frames from
/// before and after the gap are not joined.
///
/// What the loop learned about the producer's clock is kept. The gap moves it by about
/// `100 (w T)^4 / 24` for a target of `T` samples and `w` in radians per sample, under 1 ppm at
/// 2048 frames and the default bandwidth.
///
/// If the queue runs out twice within that first second, the next start keeps the target itself
/// and steers at once. That raises the average fill and learns the drift.
///
/// # Steering
///
/// A [`FillController`] does the steering, with the bandwidth set by
/// [`with_bandwidth`](Self::with_bandwidth). Its page says how fast it responds and how uneven
/// writes affect the speed. A drift of up to about 810 ppm is followed as it describes.
///
/// The loop reads the fill once at the start of each block. So the output depends a little on how
/// the sound is cut into blocks: with equal clocks and the fill on target, every cut gives the
/// same samples, and with a drifting producer two cuts read within a frame of each other.
///
/// # Audio thread
///
/// The resampler is built when the node is prepared, and playing allocates and locks nothing. A
/// NaN or infinity in the queue passes through the resampler and is gone once its window has moved
/// past.
///
/// # Preparing it again
///
/// A graph may prepare the node again once the earlier processor is gone. The resampler and loop
/// are built anew, and the queue and readings carry on. While that processor is alive, preparing
/// fails with [`InletError::AlreadyPrepared`].
#[derive(Debug)]
pub struct FollowingInlet<F: Float + rubato::Sample> {
    map: ChannelMap,
    rate: SampleRate,
    target: Samples,
    bandwidth: LoopBandwidth,
    consumer: Home<RingEnd<F>>,
    losses: Counter<Losses>,
    ratio: Gauge<ClockRatio>,
    fill: Gauge<u64>,
    lead: Gauge<u64>,
}

impl<F: Float + rubato::Sample> FollowingInlet<F> {
    /// Creates an inlet for the channels of `map`, its writer and its readings.
    ///
    /// The queue holds `capacity` frames, `rate` is the graph's sample rate, and `target` is the
    /// fill to keep. See [`FollowingInlet`] for an example and how to choose the numbers.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        capacity: Samples,
        rate: SampleRate,
        target: Samples,
    ) -> (Self, InletWriter<F>, FollowReadings) {
        // The processor's writers are reopened from these readings each time the node is prepared.
        let (_, losses_reading) = counter::<Losses>();
        let (_, ratio_reading) = gauge(ClockRatio::UNITY);
        let (_, fill_reading) = gauge(0_u64);
        let (_, lead_reading) = gauge((target + OUTPUT_DELAY).get() as u64);
        let (writer, consumer) = ring(map, capacity, rate, losses_reading.clone());
        let node = Self {
            map,
            rate,
            target,
            bandwidth: LoopBandwidth::DEFAULT,
            consumer: Home::with_value(consumer),
            losses: losses_reading.clone(),
            ratio: ratio_reading.clone(),
            fill: fill_reading.clone(),
            lead: lead_reading.clone(),
        };
        let readings = FollowReadings {
            ratio: ratio_reading,
            fill: fill_reading,
            losses: losses_reading,
            lead: lead_reading,
            positions: writer.positions(),
        };
        (node, writer, readings)
    }

    /// Sets how quickly the speed follows the producer. The default is [`LoopBandwidth::DEFAULT`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_inlet::{FollowingInlet, LoopBandwidth};
    /// use tutti_units::{Hz, SampleRate, Samples};
    ///
    /// let (node, _writer, _readings) = FollowingInlet::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     Samples::new(8192),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(2048),
    /// );
    /// let node = node.with_bandwidth(LoopBandwidth::new(Hz::new(0.1)).unwrap());
    /// ```
    #[must_use]
    pub fn with_bandwidth(self, bandwidth: LoopBandwidth) -> Self {
        Self { bandwidth, ..self }
    }
}

/// The sinc the resampler interpolates with.
fn sinc() -> SincInterpolationParameters {
    SincInterpolationParameters {
        sinc_len: SINC_LEN,
        f_cutoff: Some(0.95),
        interpolation: SincInterpolationType::Cubic,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    }
}

impl<F: Float + rubato::Sample> Node<F> for FollowingInlet<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        if config.sample_rate() != self.rate {
            return Err(PrepareError::failed(InletError::RateMismatch {
                inlet: self.rate,
                graph: config.sample_rate(),
            }));
        }
        let width = self.map.channels().count();
        let max_block = config.max_block().get();
        // The resampler's ratio is output over input, the inverse of the clock ratio; its band is
        // the clock ratio's, whose end gives the larger relative ratio.
        let resampler = Async::<F>::new_sinc(
            1.0,
            1.0 / ClockRatio::MIN.get(),
            &sinc(),
            max_block,
            width,
            FixedAsync::Output,
        )
        .map_err(PrepareError::failed)?;
        let input_max = resampler.input_frames_max();
        // The most a block reads: its frames at the top of the band and the two the resampler's
        // window takes ahead on a first read.
        let block_reads = (max_block as f64 * ClockRatio::MAX.get()).ceil() as usize + 2;
        let target = self.target.max(Samples::new(block_reads));
        let need = target + Samples::new(input_max);
        // A loan that is refused later in this call goes home when it drops.
        let (Some(consumer), Some(losses), Some(ratio), Some(fill), Some(mut lead)) = (
            self.consumer.lend(),
            self.losses.reopen(),
            self.ratio.reopen(),
            self.fill.reopen(),
            self.lead.reopen(),
        ) else {
            return Err(PrepareError::failed(InletError::AlreadyPrepared));
        };
        let have = Samples::new(consumer.consumer.buffer().capacity() / width.max(1));
        if have < need {
            return Err(PrepareError::failed(InletError::RingTooSmall {
                need,
                have,
            }));
        }
        lead.set((target + OUTPUT_DELAY).get() as u64);
        let mut ports = Declaration::new();
        let out = ports.audio_output(self.map);
        let processor = FollowProcessor {
            ring: consumer,
            resampler,
            controller: FillController::new(self.rate).with_bandwidth(self.bandwidth),
            target,
            cut_short: 0,
            lead,
            state: State::Filling { lost: false },
            // Set by the start that comes before the first read.
            cursor: Cursor::new(0),
            scratch: PlanesBuf::zero(self.map.channels(), Samples::new(input_max)),
            width,
            losses,
            ratio,
            fill,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

/// Whether the inlet is playing its ring.
#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Silence until the ring has the target.
    Filling {
        /// Whether the silence is of a stream that ran dry, and so is lost.
        lost: bool,
    },
    Playing,
}

/// Where in the input the resampler reads, from one start on.
#[derive(Clone, Copy)]
struct Cursor {
    /// The number of the first accepted frame fed to the resampler since the start.
    first: u64,
    /// The input frame of the last output frame made, counted as `first` is.
    at: f64,
    /// The input frames per output frame it was made at.
    step: f64,
}

impl Cursor {
    /// The cursor of an empty resampler about to be fed from frame `first`: its window is behind
    /// the first frame, so the last frame it made, had it made one, was [`OUTPUT_DELAY`] and one
    /// frame before it.
    fn new(first: u64) -> Self {
        Self {
            first,
            at: first as f64 - (OUTPUT_DELAY.get() + 1) as f64,
            step: 1.0,
        }
    }

    /// Passes over `frames` output frames at a step that moves in equal parts to `step`, as the
    /// resampler's does; gives the offset and the input frame of the first of them that is at or
    /// past `first`. The frames before it are the resampler's window filling after a start, at
    /// most [`OUTPUT_DELAY`] and two of them.
    fn advance(&mut self, frames: usize, step: f64) -> Option<(usize, f64)> {
        let part = (step - self.step) / frames as f64;
        let (from, last) = (self.at, self.step);
        let at = |offset: usize| {
            let n = (offset + 1) as f64;
            from + n * last + part * n * (n + 1.0) / 2.0
        };
        self.at = at(frames - 1);
        self.step = step;
        (0..frames.min(OUTPUT_DELAY.get() + 3))
            .map(|offset| (offset, at(offset)))
            .find(|&(_, input)| input >= self.first as f64)
    }
}

struct FollowProcessor<F: Float + rubato::Sample> {
    ring: Loan<RingEnd<F>>,
    resampler: Async<F>,
    controller: FillController,
    /// The fill a start waits for.
    target: Samples,
    /// The starts in a row whose ring ran dry before the controller had a set point.
    cut_short: u8,
    lead: GaugeWriter<u64>,
    /// The input a block reads: what the ring gave, then silence for what it lacked.
    scratch: PlanesBuf<F>,
    width: usize,
    losses: CounterWriter<Losses>,
    ratio: GaugeWriter<ClockRatio>,
    fill: GaugeWriter<u64>,
    out: AudioOutput,
    state: State,
    cursor: Cursor,
}

impl<F: Float + rubato::Sample> FollowProcessor<F> {
    /// Plays `frames` frames of silence: the call the resampler could not take.
    fn silence(io: &mut Io<'_, '_, F>, out: AudioOutput) {
        io.audio_output(out).silence();
    }

    /// Says that nothing after the last frame made is played without a gap. What the resampler
    /// still has then is never played.
    fn end_position(&mut self) {
        let end = (self.cursor.at + self.cursor.step).min(self.ring.taken as f64);
        self.ring.position.end_at(SampleSpan::clamped(end));
    }

    /// Starts to play when the ring of `in_ring` frames has the target and the frame the
    /// resampler's window takes ahead on its first read: drops the older frames and gives the
    /// fill the loop reads, the target. `None` while the ring has less.
    fn start(&mut self, in_ring: usize) -> Option<usize> {
        let target = self.target.get();
        let older = in_ring.checked_sub(target + 1)?;
        if let Ok(chunk) = self.ring.consumer.read_chunk(older * self.width) {
            chunk.commit_all();
            self.ring.taken += older as u64;
        }
        self.cursor = Cursor::new(self.ring.taken);
        if self.cut_short >= 2 {
            self.controller.hold(self.target);
        } else {
            self.controller.restart();
        }
        self.lead.set((self.target + OUTPUT_DELAY).get() as u64);
        self.state = State::Playing;
        Some(target)
    }
}

/// A graph can go on without the node, and nobody knows for how long.
impl<F: Float + rubato::Sample> Drop for FollowProcessor<F> {
    fn drop(&mut self) {
        self.end_position();
    }
}

impl<F: Float + rubato::Sample> Processor<F> for FollowProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let start = io.output_frame();
        let mut in_ring = self.ring.consumer.slots() / self.width.max(1);
        let mut fill = in_ring;
        if let State::Filling { lost } = self.state {
            let Some(kept) = self.start(in_ring) else {
                self.fill.set(in_ring as u64);
                if lost {
                    self.losses.add(Losses::lost(frames.get() as u64));
                }
                Self::silence(io, self.out);
                return;
            };
            fill = kept;
            in_ring = self.ring.consumer.slots() / self.width.max(1);
        }
        self.fill.set(fill as u64);
        let averaging = self.controller.set_point().is_none();
        let ratio = self.controller.observe(Samples::new(fill), frames);
        self.ratio.set(ratio);
        if averaging && let Some(set_point) = self.controller.set_point() {
            self.cut_short = 0;
            self.lead.set((set_point + OUTPUT_DELAY).get() as u64);
        }
        // The resampler's ratio is output frames per input frame; a ratio in the band is in its
        // own, so the three calls below cannot refuse, and a refusal plays silence.
        let steered = self.resampler.set_chunk_size(frames.get()).is_ok()
            && self
                .resampler
                .set_resample_ratio(1.0 / ratio.get(), true)
                .is_ok();
        let need = self.resampler.input_frames_next();
        if !steered || need > self.scratch.frames().get() {
            Self::silence(io, self.out);
            return;
        }
        let ready = in_ring.min(need);
        let mut input = self.scratch.as_planes_mut();
        pop_into(&mut self.ring.consumer, &mut input, 0, ready);
        self.ring.taken += ready as u64;
        for channel in 0..self.width {
            input.plane_mut(channel)[ready..need].fill(F::SILENCE);
        }
        if ready < need {
            self.losses.add(Losses::lost((need - ready) as u64));
        }
        let mut out = io.audio_output(self.out);
        if self
            .resampler
            .process_into_buffer(&self.scratch.as_planes(), &mut out, None)
            .is_err()
        {
            out.silence();
        } else if let Some((offset, input)) = self.cursor.advance(frames.get(), ratio.get()) {
            self.ring.position.set(InletPosition {
                output: start + Samples::new(offset),
                input: SampleSpan::clamped(input),
                ratio,
                first_input: SampleSpan::clamped(self.cursor.first as f64),
                end_input: None,
            });
        }
        if ready < need {
            // The ring is dry: the next start is from an empty window.
            self.end_position();
            self.resampler.reset();
            if self.controller.set_point().is_none() {
                self.cut_short = self.cut_short.saturating_add(1);
            }
            self.state = State::Filling { lost: true };
        }
    }
}
