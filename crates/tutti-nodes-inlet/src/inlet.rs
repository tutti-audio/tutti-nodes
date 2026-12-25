//! The inlet that plays its ring as it is.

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

/// A node that plays the frames a producer writes into a ring, one ring frame for each output
/// frame.
///
/// # Ports
///
/// One audio output, of the [`ChannelMap`] given to [`new`](Self::new), and no input.
///
/// # The ring
///
/// The ring holds the capacity given to [`new`](Self::new), in frames, and the producer's end is
/// the [`InletWriter`] `new` returns. The node reads what the ring holds at the start of each
/// block, at most the block's length, in the order it was written, and plays frames the ring does
/// not hold as silence and counts them in [`InletWriter::losses`]. Whatever the ring holds is
/// played bit for bit: no gain, no rate change, nothing dropped or repeated, so a producer whose
/// clock is not the graph's fills the ring or runs it dry over time, which the writer's refusals
/// and the losses show. A producer whose clock drifts is read by a [`FollowingInlet`](crate::FollowingInlet).
///
/// # Positions
///
/// [`InletWriter::positions`] reads which accepted frame the node played at which output frame:
/// a whole number, at a [`ratio`](crate::InletPosition::ratio) of 1, written by each block that
/// plays a frame.
///
/// # Rate
///
/// The `rate` given to [`new`](Self::new) is the producer's nominal rate. A graph that runs at
/// another rate is refused when the node is prepared, with [`InletError::RateMismatch`]: an
/// inlet is never resampled between rates.
///
/// # Latency, tail and idle
///
/// No latency: a frame the ring holds when the block starts plays in it. The node never reports
/// idle, because nothing in a ring can wake a skipped node and a skipped inlet would let the
/// ring fill; it is the source of a stream, so the renderer calls it every block.
///
/// A ring has one reader at a time: the graph may prepare the node again (a restart with another
/// configuration) once the previous processor is dropped, and a `prepare` while that processor is
/// alive is refused with [`InletError::AlreadyPrepared`]. The ring and the losses go on across the
/// two.
///
/// # Example
///
/// ```
/// use tutti_buffers::{ChannelMap, Interleaved};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_inlet::Inlet;
/// use tutti_units::{SampleRate, Samples};
///
/// let (mut inlet, mut writer) =
///     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(1024), SampleRate::HZ_48000);
/// writer.push(Interleaved::mono(&[0.25, 0.5])).unwrap();
///
/// let (declaration, _processor) = prepare_alone(&mut inlet, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// assert_eq!(declaration.audio_inputs().len(), 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Inlet<F: Float> {
    map: ChannelMap,
    rate: SampleRate,
    consumer: Home<RingEnd<F>>,
    losses: Counter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Inlet<F> {
    /// An inlet of `map` over a ring of `capacity` frames, for a graph at `rate`, and the
    /// writer the producer holds.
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
            losses,
            width: self.map.channels().count(),
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct InletProcessor<F: Float> {
    ring: Loan<RingEnd<F>>,
    losses: CounterWriter<Losses>,
    width: usize,
    out: AudioOutput,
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
            ring.position.set(InletPosition {
                output: start,
                input: SampleSpan::clamped(ring.taken as f64),
                ratio: ClockRatio::UNITY,
            });
            ring.taken += ready as u64;
        }
        for channel in 0..self.width {
            out.plane_mut(channel)[ready..frames].fill(F::SILENCE);
        }
        if ready < frames {
            self.losses.add(Losses::lost((frames - ready) as u64));
        }
    }
}
