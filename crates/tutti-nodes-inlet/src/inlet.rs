//! The inlet that plays its queue as it is.

use crate::error::InletError;
use crate::ring::{Home, InletWriter, Loan, RingEnd, pop_into, ring};
use crate::{ClockRatio, InletPosition};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Losses, SampleRate, SampleSpan, Samples};

/// Plays the samples a producer writes, exactly as written.
///
/// Take it when the producer keeps pace with the graph: it waits while the queue is full, or the
/// same sound card times it. If the producer has a clock of its own, such as a second device, the
/// queue slowly fills or runs out; use [`FollowingInlet`](crate::FollowingInlet) then.
///
/// No gain or rate change is applied, and no sample is dropped or repeated. When the queue has too
/// few frames for a block, the rest of the block is silence, and [`InletWriter::losses`] counts
/// the missing frames.
///
/// A longer queue rides out longer pauses of the producer. It adds no delay on its own: what is in
/// it when a block starts plays in that block.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio output 0 | the samples, with the channels given to [`new`](Self::new) |
///
/// # Latency, tail and idle
///
/// The inlet adds no latency and has no tail. It never rests.
///
/// # Preparing it again
///
/// A graph may prepare a node more than once, after its earlier processor is gone. The queue and
/// the loss count carry on. While that processor is alive, preparing fails with
/// [`InletError::AlreadyPrepared`].
///
/// # Examples
///
/// See the [crate page](crate#examples) for an inlet in a graph, and [`InletError`] for a graph at
/// another rate.
#[derive(Debug)]
pub struct Inlet<F: Float> {
    map: ChannelMap,
    rate: SampleRate,
    consumer: Home<RingEnd<F>>,
    losses: Counter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Inlet<F> {
    /// Creates an inlet for the channels of `map`, and its writer.
    ///
    /// The queue holds `capacity` frames. `rate` is the sample rate the producer writes at; the
    /// graph must run at the same.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_inlet::Inlet;
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let (_node, writer) =
    ///     Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(4096), SampleRate::HZ_48000);
    /// assert_eq!(writer.capacity(), Samples::new(4096));
    /// assert_eq!(writer.sample_rate(), SampleRate::HZ_48000);
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, capacity: Samples, rate: SampleRate) -> (Self, InletWriter<F>) {
        let (losses, reading) = counter::<Losses>();
        drop(losses);
        let (writer, consumer) = ring(map, capacity, rate, reading.clone());
        let node = Self {
            map,
            rate,
            consumer: Home::with_value(consumer),
            losses: reading,
            float: PhantomData,
        };
        (node, writer)
    }
}

impl<F: Float> Node<F> for Inlet<F> {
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
        // A loan that is refused later in this call goes home when it drops.
        let (Some(consumer), Some(losses)) = (self.consumer.lend(), self.losses.reopen()) else {
            return Err(PrepareError::failed(InletError::AlreadyPrepared));
        };
        let mut ports = Declaration::new();
        let out = ports.audio_output(self.map);
        let processor = InletProcessor {
            ring: consumer,
            first_input: None,
            losses,
            width: self.map.channels().count(),
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct InletProcessor<F: Float> {
    ring: Loan<RingEnd<F>>,
    /// The first frame played since the queue ran out, `None` while it is empty.
    first_input: Option<SampleSpan>,
    losses: CounterWriter<Losses>,
    width: usize,
    out: AudioOutput,
}

/// A graph can go on without the node, and nobody knows for how long.
impl<F: Float> Drop for InletProcessor<F> {
    fn drop(&mut self) {
        self.ring.end_position();
    }
}

impl<F: Float> Processor<F> for InletProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let mut out = io.audio_output(self.out);
        let frames = out.frames().get();
        let ring = &mut *self.ring;
        let ready = (ring.consumer.slots() / self.width.max(1)).min(frames);
        pop_into(&mut ring.consumer, &mut out, 0, ready);
        if ready > 0 {
            let input = SampleSpan::clamped(ring.taken as f64);
            ring.position.set(InletPosition {
                output: start,
                input,
                ratio: ClockRatio::UNITY,
                first_input: *self.first_input.get_or_insert(input),
                end_input: None,
            });
            ring.taken += ready as u64;
        }
        if ready < frames {
            ring.end_position();
            self.first_input = None;
        }
        for channel in 0..self.width {
            out.plane_mut(channel)[ready..frames].fill(F::SILENCE);
        }
        if ready < frames {
            self.losses.add(Losses::lost((frames - ready) as u64));
        }
    }
}
