//! The inlet that follows its producer's clock.

use crate::controller::{ClockRatio, FillController, LoopBandwidth};
use crate::error::InletError;
use crate::ring::{Home, InletWriter, Loan, pop_into, ring};
use rtrb::Consumer;
use rubato::{
    Adjustable, Async, FixedAsync, Resampler, Resizable, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use tutti_buffers::{ChannelMap, Float, PlanesBuf};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::{Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge};
use tutti_units::{Losses, SampleRate, Samples};

/// The length of the sinc the resampler interpolates with, in taps.
const SINC_LEN: usize = 64;

/// The frames the resampler delays its input by at the nominal rate: the sinc is centred between
/// its middle taps, `SINC_LEN / 2 - 1` frames behind the frame it is read for.
///
/// The resampler's own `output_delay` reports `SINC_LEN / 2`, a frame more: the first call takes
/// a frame more input than it gives, which `prepare` counts in the ring it needs.
pub const OUTPUT_DELAY: Samples = Samples::new(SINC_LEN / 2 - 1);

/// A sample type the following inlet resamples: `f32` and `f64`.
///
/// It is implemented for every [`Float`] the resampler takes, and it is no more than that bound
/// named once.
pub trait Resamplable: Float + rubato::Sample {}

impl<F: Float + rubato::Sample> Resamplable for F {}

/// The readings of a [`FollowingInlet`] once it plays. Clones share the cells.
///
/// The ratio, the fill and the losses are measurements the node writes once per block, so reading
/// them from any thread is wait-free.
#[derive(Clone, Debug)]
pub struct FollowReadings {
    ratio: Gauge<ClockRatio>,
    fill: Gauge<u64>,
    losses: Counter<Losses>,
    lead: Samples,
}

impl FollowReadings {
    /// The ratio the last block read the ring at: input frames per output frame.
    /// [`ClockRatio::UNITY`] until the first block. Away from unity by the producer's drift once the
    /// loop has converged: [`ClockRatio::to_ppm`] reads it in parts per million.
    #[must_use]
    pub fn ratio(&self) -> ClockRatio {
        self.ratio.get()
    }

    /// The frames the ring had when the last block began: zero until the first block.
    #[must_use]
    pub fn fill(&self) -> Samples {
        Samples::new(usize::try_from(self.fill.get()).unwrap_or(usize::MAX))
    }

    /// The frames of input the node played as silence because the ring did not hold them:
    /// cumulative, never reset on read.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }

    /// The frames between the producer's newest frame and the one at the output once the loop
    /// holds its target: the target fill and the resampler's [`OUTPUT_DELAY`].
    ///
    /// It is a reading, not latency the graph compensates: the node declares none.
    #[must_use]
    pub const fn lead(&self) -> Samples {
        self.lead
    }
}

/// An audio inlet that follows its producer's clock.
///
/// A producer whose clock is a little fast or slow against the graph's fills the ring of an
/// [`Inlet`](crate::Inlet) or runs it dry. This node reads its ring through a sinc resampler
/// whose ratio a PI loop on the ring's fill steers every block, holding the fill at a target: the
/// resampler absorbs the drift and no frame is dropped or repeated. It corrects drift only. The
/// ratio stays within the [`ClockRatio`] band, 1000 ppm either way (a drift of up to about 880 ppm is followed with the loop's model, see [`FillController`]), and the producer's nominal
/// rate is the graph's: a graph prepared at another rate is refused, with
/// [`InletError::RateMismatch`].
///
/// # Ports
///
/// One audio output, of the [`ChannelMap`] given to [`new`](Self::new), and no input.
///
/// # The loop
///
/// The loop is a [`FillController`] at the graph's rate: critically damped, its natural frequency
/// the [`with_bandwidth`](Self::with_bandwidth) (0.05 Hz by default), so a producer `d` fast moves the fill
/// at most `d / (e w)` frames off the target and the fill is within 1% of that peak after `8 / w`,
/// the controller's documentation has the model. The ratio the loop converges at is `1 + d`; read it
/// from [`FollowReadings::ratio`].
///
/// # Block length
///
/// The loop reads the fill once a block, at its start. A producer's pushes arrive between blocks,
/// so a read at the same place of every block is what keeps the push's sawtooth out of the ratio,
/// and the output depends on where the stream is cut. At equal rates, with the fill on its target,
/// the ratio is 1 and every cut gives the same bits; with a drifting producer two cuts read the
/// stream within a frame of each other.
///
/// # Latency and the lead
///
/// The node declares no latency. The resampler delays its input by [`OUTPUT_DELAY`] frames and the
/// ring is kept `target` frames ahead of the output so that jitter in the producer's pushes does not
/// run it dry; the two make [`FollowReadings::lead`], a reading of how far behind its producer the
/// output plays. A source with no input has nothing to align a latency to, and a declared one
/// would delay every parallel path of the mix for a live input.
///
/// # The ring
///
/// A ring that cannot hold the target, the resampler's delay and the input one block of
/// the largest length reads at the top of the band is refused when the node is prepared, with
/// [`InletError::RingTooSmall`] and both figures in frames.
///
/// # Losses
///
/// A ring that holds fewer frames than a block's read needs plays the missing frames as silence
/// into the resampler and counts them in [`FollowReadings::losses`] and [`InletWriter::losses`],
/// the same cell; a ring the loop cannot hold at its target (a drift past the band) fills until the
/// writer's push is refused.
///
/// # Real time
///
/// The resampler is built in `prepare`, sized for the largest block at the top of the band, and the
/// processor allocates and locks nothing. A NaN or an infinity in the ring passes through the
/// resampler's window and is gone from its output once the window has moved past; nothing latches.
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
///     Samples::new(2048),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// );
/// writer.push(Interleaved::mono(&[0.0; 512])).unwrap();
/// assert_eq!(readings.ratio(), ClockRatio::UNITY);
/// assert_eq!(readings.lead(), Samples::new(512 + 31));
///
/// let (declaration, _processor) = prepare_alone(&mut inlet, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct FollowingInlet<F: Resamplable> {
    map: ChannelMap,
    rate: SampleRate,
    target: Samples,
    bandwidth: LoopBandwidth,
    consumer: Home<Consumer<F>>,
    losses: Counter<Losses>,
    ratio: Gauge<ClockRatio>,
    fill: Gauge<u64>,
}

impl<F: Resamplable> FollowingInlet<F> {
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
        };
        let readings = FollowReadings {
            ratio: ratio_reading,
            fill: fill_reading,
            losses: losses_reading,
            lead: target + OUTPUT_DELAY,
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

impl<F: Resamplable> Node<F> for FollowingInlet<F> {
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
        let need = self.target + Samples::new(input_max);
        // A loan that is refused later in this call goes home when it drops.
        let (Some(consumer), Some(losses), Some(ratio), Some(fill)) = (
            self.consumer.lend(),
            self.losses.reopen(),
            self.ratio.reopen(),
            self.fill.reopen(),
        ) else {
            return Err(PrepareError::failed(InletError::AlreadyPrepared));
        };
        let have = Samples::new(consumer.buffer().capacity() / width.max(1));
        if have < need {
            return Err(PrepareError::failed(InletError::RingTooSmall {
                need,
                have,
            }));
        }
        let mut ports = Declaration::new();
        let out = ports.audio_output(self.map);
        let processor = FollowProcessor {
            consumer,
            resampler,
            controller: FillController::new(self.target, self.rate).with_bandwidth(self.bandwidth),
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

struct FollowProcessor<F: Resamplable> {
    consumer: Loan<Consumer<F>>,
    resampler: Async<F>,
    controller: FillController,
    /// The input a block reads: what the ring gave, then silence for what it lacked.
    scratch: PlanesBuf<F>,
    width: usize,
    losses: CounterWriter<Losses>,
    ratio: GaugeWriter<ClockRatio>,
    fill: GaugeWriter<u64>,
    out: AudioOutput,
}

impl<F: Resamplable> FollowProcessor<F> {
    /// Plays `frames` frames of silence: the call the resampler could not take.
    fn silence(io: &mut Io<'_, '_, F>, out: AudioOutput) {
        io.audio_output(out).silence();
    }
}

impl<F: Resamplable> Processor<F> for FollowProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let in_ring = self.consumer.slots() / self.width.max(1);
        let ratio = self.controller.observe(Samples::new(in_ring), frames);
        self.ratio.set(ratio);
        self.fill.set(in_ring as u64);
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
        pop_into(&mut self.consumer, &mut input, 0, ready);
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
        }
    }
}
