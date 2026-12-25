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

/// The frames the resampler delays its input by at the nominal rate: the sinc is centred between
/// its middle taps, `SINC_LEN / 2 - 1` frames behind the frame it is read for.
///
/// The resampler's own `output_delay` reports `SINC_LEN / 2`, a frame more: the first call takes
/// a frame more input than it gives, which `prepare` counts in the ring it needs.
pub const OUTPUT_DELAY: Samples = Samples::new(SINC_LEN / 2 - 1);

/// The readings of a [`FollowingInlet`]. Clones share the cells.
///
/// The ratio, the fill, the losses and the lead are values the node writes, so reading them from
/// any thread is wait-free.
#[derive(Clone, Debug)]
pub struct FollowReadings {
    ratio: Gauge<ClockRatio>,
    fill: Gauge<u64>,
    losses: Counter<Losses>,
    lead: Gauge<u64>,
    positions: InletPositions,
}

impl FollowReadings {
    /// The reader of which input frame the node played at which output frame, with the fraction
    /// the resampler reads at and its delay taken in. It is [`InletWriter::positions`].
    #[must_use]
    pub fn positions(&self) -> InletPositions {
        self.positions.clone()
    }

    /// The ratio the last block read the ring at: input frames per output frame.
    /// [`ClockRatio::UNITY`] until the first block. Away from unity by the producer's drift once the
    /// loop has converged: [`ClockRatio::to_ppm`] reads it in parts per million.
    #[must_use]
    pub fn ratio(&self) -> ClockRatio {
        self.ratio.get()
    }

    /// The frames the ring had when the last block began: zero until the first block. In a block
    /// that starts to play it is the target, with the older frames dropped.
    #[must_use]
    pub fn fill(&self) -> Samples {
        Samples::new(usize::try_from(self.fill.get()).unwrap_or(usize::MAX))
    }

    /// The frames of input the node played as silence because the ring did not have them, from
    /// the block that ran the ring dry until the one that plays again: cumulative, never reset on
    /// read.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }

    /// The frames between the producer's newest frame and the one at the output: the fill the loop
    /// keeps and the resampler's [`OUTPUT_DELAY`].
    ///
    /// The fill the loop keeps is the target for the first second a start plays, and from then the
    /// mean fill of that second. The distance at the start of a block is within a push and an
    /// output callback of this, the depth of the ring's sawtooth: the ring is read at the start of
    /// a block, it rises by a push and falls by the blocks of a callback. A target under what a
    /// block reads is raised to that when the node is prepared.
    ///
    /// It is a reading, not latency the graph compensates: the node declares none.
    #[must_use]
    pub fn lead(&self) -> Samples {
        Samples::new(usize::try_from(self.lead.get()).unwrap_or(usize::MAX))
    }
}

/// An audio inlet that follows its producer's clock.
///
/// A producer whose clock is a little fast or slow against the graph's fills the ring of an
/// [`Inlet`](crate::Inlet) or runs it dry. This node reads its ring through a sinc resampler
/// whose ratio a PI loop on the ring's fill steers every block, holding the fill at a target: the
/// resampler absorbs the drift and no frame is dropped or repeated. It corrects drift only. The
/// ratio stays within the [`ClockRatio`] band, 1000 ppm either way (a drift of up to about 810 ppm is followed with the loop's model, see [`FillController`]), and the producer's nominal
/// rate is the graph's: a graph prepared at another rate is refused, with
/// [`InletError::RateMismatch`].
///
/// # Ports
///
/// One audio output, of the [`ChannelMap`] given to [`new`](Self::new), and no input.
///
/// # The loop
///
/// The loop is a [`FillController`] at the graph's rate, which keeps the mean fill of a start's
/// first second (see "Starting"): a low-pass on the fill's error and a
/// critically damped PI loop, its natural frequency the
/// [`with_bandwidth`](Self::with_bandwidth) (0.05 Hz by default), so a producer `d` fast moves the
/// fill at most `0.452 d / w` frames off the target and the fill is within 1% of that peak after
/// `8 / w`, the controller's documentation has the model. The ratio the loop converges at is
/// `1 + d`; read it from [`FollowReadings::ratio`].
///
/// # Block length
///
/// The loop reads the fill once a block, at its start, so the output depends on where the stream
/// is cut. At equal rates, with the fill on its target, the ratio is 1 and every cut gives the same
/// bits; with a drifting producer two cuts read the stream within a frame of each other.
///
/// # Pushes and the ratio
///
/// The low-pass takes the sawtooth of a producer's pushes out of the ratio: at the default
/// bandwidth a producer level with the graph that pushes up to 2048 frames at a time swings it by
/// under 10 ppm (0.02 cent). A producer whose clock drifts, or whose pushes are near a whole ratio
/// of the blocks' length, also beats against the blocks, and the slow sawtooth that leaves in the
/// fill passes the low-pass: several hundred ppm at 500 ppm of drift in blocks of 64 frames, about
/// 1000 ppm where pushes and blocks are of one length. The controller's documentation has the
/// figures and why no filter of the fill removes it.
///
/// # Starting
///
/// The node plays silence until the ring has the target fill, and the one frame more that the
/// resampler's window takes ahead. In the block that finds them there, the node drops the frames
/// older than those and plays: the output is the target's distance behind the newest frame from
/// its first frame on. A producer that never brings the target is never played, and nothing is
/// counted: no frame was missing from a stream that did not start. A ring with no room for the
/// target and one of the producer's pushes may never have the target.
///
/// For the first second that plays, the ratio is not steered: 1 at the first start, and after a
/// gap what the loop had learned. The mean fill of that second is what the loop keeps from then
/// ([`FillController`], "The set point"), so the delay stays where the start put it. The fill at
/// a start is at the top of its sawtooth, and the mean is under the target by about half a push
/// and half an output callback: the ring then falls a push and a callback under the target, and
/// at times a little more where their lengths share no large divisor. So `target` covers the
/// producer's push, the whole output callback of the graph (every block it renders before the
/// producer can push again, not one block), and the frames a drift moves in a second (48 at
/// 1000 ppm and 48 kHz).
///
/// A block that finds fewer frames than it reads plays them, then silence, and the node waits for
/// the target again as at its start, so a producer that stalls is heard as one gap and not as a
/// stream chopped for as long as the loop takes to fill the ring. The new start empties the
/// resampler, whose window would otherwise join frames from both sides of the gap. The loop keeps
/// its integral: what it has learned is the producer's clock, which a gap does not change. While
/// the ring runs out before the gap the loop reads an error it did not cause, of which the low-pass
/// has passed little on by the gap, and the new start forgets the rest: the integral moves by about
/// `100 (w T)^4 / 24` for a target `T` and a natural frequency `w` in radians per frame where that
/// is small, under 1 ppm at 2048 frames and the default bandwidth.
///
/// A ring that runs dry twice in a row within that first second has a target too small for its
/// pushes, or a producer past the band, and a loop that only ever averaged would not learn
/// either: the next start keeps the target itself, closing the loop at once, which raises the
/// mean fill and learns the drift.
///
/// # Latency and the lead
///
/// The node declares no latency. The resampler delays its input by [`OUTPUT_DELAY`] frames and the
/// ring is kept ahead of the output, at the fill the loop keeps, so that a producer's pushes do not
/// run it dry; the two make [`FollowReadings::lead`], a reading of how far behind its producer the
/// output plays. The ring is read a block at a time, so it cannot be kept under what a block
/// reads: a `target` below the largest block at the top of the band, and two frames, is raised to
/// that.
///
/// It is not declared as latency: a source with no input has nothing to align one to, and a
/// declared latency would delay every parallel path of the mix for a live input.
///
/// # Positions
///
/// [`FollowReadings::positions`] reads which accepted frame, with its fraction, the node played at
/// which output frame, the resampler's [`OUTPUT_DELAY`] taken in, written by each block that plays
/// one. The first frames after a start are the resampler's window filling, up to the delay: the
/// pair of the block that has them is of its first output frame at or past the start's first
/// input.
///
/// # The ring
///
/// A ring that cannot hold the target, the resampler's delay and the input one block of
/// the largest length reads at the top of the band is refused when the node is prepared, with
/// [`InletError::RingTooSmall`] and both figures in frames.
///
/// # Losses
///
/// A ring that has fewer frames than a block's read needs plays the missing frames as silence
/// into the resampler and counts them in [`FollowReadings::losses`] and [`InletWriter::losses`],
/// the same cell, and every frame of silence from then until the node plays again counts with
/// them. The silence before the first start is no loss, nor are the older frames a start drops. A
/// ring the loop cannot keep at its target (a drift past the band) fills until the writer's push is
/// refused, or runs dry.
///
/// # Real time
///
/// The resampler is built in `prepare`, sized for the largest block at the top of the band, and the
/// processor allocates and locks nothing. A NaN or an infinity in the ring passes through the
/// resampler's window and is gone from its output once the window has moved past; nothing latches.
/// A start drops frames by moving the ring's read index, however many they are.
///
/// The node never reports idle. A ring has one reader at a time: the graph may prepare the node again
/// (a restart at another block size) once the previous processor is dropped, which builds the
/// resampler and the loop anew for the new configuration and keeps the ring and the readings, and a
/// `prepare` while that processor is alive is refused with [`InletError::AlreadyPrepared`].
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelMap, Interleaved};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_inlet::{ClockRatio, FollowingInlet};
/// use tutti_units::{SampleRate, Samples};
///
/// let (mut inlet, mut writer, readings) = FollowingInlet::<f32>::new(
///     ChannelMap::MONO,
///     Samples::new(4096),
///     SampleRate::HZ_48000,
///     Samples::new(1024),
/// );
/// writer.push(Interleaved::mono(&[0.0; 512])).unwrap();
/// assert_eq!(readings.ratio(), ClockRatio::UNITY);
/// assert_eq!(readings.lead(), Samples::new(1024 + 31));
///
/// let (declaration, _processor) = prepare_alone(&mut inlet, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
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
    /// An inlet of `map` over a ring of `capacity` frames, for a graph at `rate`, holding `target`
    /// frames in the ring; the writer the producer holds, and the readings.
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

    /// The loop bandwidth: how fast the ratio follows the fill. The default is
    /// [`LoopBandwidth::DEFAULT`].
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
            });
        }
        if ready < need {
            // The ring is dry: the next start is from an empty window.
            self.resampler.reset();
            if self.controller.set_point().is_none() {
                self.cut_short = self.cut_short.saturating_add(1);
            }
            self.state = State::Filling { lost: true };
        }
    }
}
