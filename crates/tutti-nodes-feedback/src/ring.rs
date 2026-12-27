//! The ring a pair shares: a ring of atomic samples per channel and the two positions that say
//! whether the halves are in step.

use core::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tutti_buffers::{AtomicSample, AtomicSamples, Float};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::Samples;

/// The delay of a loop is shorter than the longest block its graph computes.
///
/// `prepare` of either end fails with this.
///
/// # Examples
///
/// A delay of one frame, in a graph with blocks of up to 512:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::RenderConfig;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_nodes_feedback::feedback;
/// use tutti_units::Samples;
///
/// let (mut send, _back) = feedback::<f32>(ChannelMap::MONO, Samples::new(1))?;
/// assert!(NodeRig::prepare(&mut send, RenderConfig::default()).is_err());
/// # Ok::<(), tutti_nodes_feedback::DelayTooLong>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DelayShorterThanBlock {
    /// The delay of the loop, in frames.
    pub delay: usize,
    /// The longest block of the graph, in frames.
    pub max_block: usize,
}

impl fmt::Display for DelayShorterThanBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a feedback delay of {} frames is shorter than the largest block of {} frames",
            self.delay, self.max_block
        )
    }
}

impl core::error::Error for DelayShorterThanBlock {}

/// The longest delay a loop can have: about 87 seconds at 48 kHz, 21 at 192 kHz.
pub const MAX_DELAY: Samples = Samples::new(1 << 22);

/// The delay of a loop is longer than [`MAX_DELAY`].
///
/// [`feedback`](crate::feedback) fails with this, so that a wrong number is not an allocation of
/// all the memory there is.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_feedback::{MAX_DELAY, feedback};
/// use tutti_units::Samples;
///
/// let refused = feedback::<f32>(ChannelMap::MONO, Samples::new(usize::MAX)).unwrap_err();
/// assert_eq!(refused.delay, Samples::new(usize::MAX));
/// assert!(feedback::<f32>(ChannelMap::MONO, MAX_DELAY).is_ok());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DelayTooLong {
    /// The delay asked for.
    pub delay: Samples,
}

impl fmt::Display for DelayTooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a feedback delay of {} frames is longer than the longest, {} frames",
            self.delay.get(),
            MAX_DELAY.get()
        )
    }
}

impl core::error::Error for DelayTooLong {}

/// An end of a loop was prepared again while the processor from before is still alive.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::RenderConfig;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_nodes_feedback::feedback;
/// use tutti_units::Samples;
///
/// let (mut send, _back) = feedback::<f32>(ChannelMap::MONO, Samples::new(512))?;
/// let first = NodeRig::prepare(&mut send, RenderConfig::default())?;
/// assert!(NodeRig::prepare(&mut send, RenderConfig::default()).is_err());
/// drop(first);
/// assert!(NodeRig::prepare(&mut send, RenderConfig::default()).is_ok());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct PreviousProcessorAlive;

impl fmt::Display for PreviousProcessorAlive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the processor of this half's last prepare is still alive")
    }
}

impl core::error::Error for PreviousProcessorAlive {}

/// The state the two halves of a pair share.
///
/// Stream position `q` of a channel is the sample at index `q % capacity` of its ring. The send
/// writes stream positions `delay + position ..` and the return reads `position ..`, where
/// `position` is the number of frames each half has been called for. The ring holds `2 * delay`
/// frames, so for a block of `n <= delay` frames the two ranges are `delay` apart and never share
/// an index: either half may run first, or both at once. The stream positions under `delay` are the
/// silence the ring starts with.
pub(crate) struct Ring<F: Float + AtomicSample> {
    cells: Box<[F::Atom]>,
    channels: usize,
    /// Frames of one channel: twice the delay.
    capacity: usize,
    delay: usize,
    /// Frames the send has been called for, published at the end of each block.
    sent: AtomicU64,
    /// Frames the return has been called for, published at the end of each block.
    returned: AtomicU64,
    lost: SharedCounterWriter<Samples>,
    /// Whether the processor of each half's last `prepare` is alive: send, return.
    alive: [AtomicBool; 2],
}

impl<F: Float + AtomicSample> fmt::Debug for Ring<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ring")
            .field("channels", &self.channels)
            .field("delay", &self.delay)
            .finish_non_exhaustive()
    }
}

/// The half of a pair a call is for.
#[derive(Clone, Copy)]
pub(crate) enum Half {
    Send = 0,
    Return = 1,
}

impl<F: Float + AtomicSample> Ring<F> {
    /// A ring of `channels` channels for a delay of `delay` frames, holding silence.
    pub(crate) fn new(channels: usize, delay: usize) -> Self {
        let capacity = (2 * delay).max(1);
        Self {
            cells: (0..channels * capacity)
                .map(|_| F::atom(F::SILENCE))
                .collect(),
            channels,
            capacity,
            delay,
            sent: AtomicU64::new(0),
            returned: AtomicU64::new(0),
            lost: shared_counter().0,
            alive: [AtomicBool::new(false), AtomicBool::new(false)],
        }
    }

    pub(crate) const fn delay(&self) -> usize {
        self.delay
    }

    pub(crate) fn losses(&self) -> SharedCounter<Samples> {
        self.lost.reader().clone()
    }

    /// Takes the half back for a processor and starts it over: it has been called for no frames.
    /// The return also fills the ring with silence, so that after both halves are prepared again
    /// the ring holds exactly the delay's frames of silence, as at the first `prepare`.
    ///
    /// # Errors
    ///
    /// [`PreviousProcessorAlive`] while the processor of the half's last call is not dropped.
    pub(crate) fn restart(&self, half: Half) -> Result<(), PreviousProcessorAlive> {
        if self.alive[half as usize].swap(true, Ordering::AcqRel) {
            return Err(PreviousProcessorAlive);
        }
        match half {
            Half::Send => self.sent.store(0, Ordering::Release),
            Half::Return => {
                for cell in &*self.cells {
                    F::store(cell, F::SILENCE);
                }
                self.returned.store(0, Ordering::Release);
            }
        }
        Ok(())
    }

    /// Gives the half back: its processor is dropped. A store, never a free.
    pub(crate) fn release(&self, half: Half) {
        self.alive[half as usize].store(false, Ordering::Release);
    }

    fn position(&self, half: Half) -> &AtomicU64 {
        match half {
            Half::Send => &self.sent,
            Half::Return => &self.returned,
        }
    }

    /// Whether the half that is not `half` has been called for as many frames as `half`, or for the
    /// block `half` is about to run as well. Anything else means the two have been called a
    /// different number of times or for different lengths, and the frames of the block are counted
    /// as lost.
    pub(crate) fn is_in_step(&self, half: Half, position: u64, frames: usize) -> bool {
        let other = match half {
            Half::Send => &self.returned,
            Half::Return => &self.sent,
        }
        .load(Ordering::Acquire);
        let in_step = other == position || other == position + frames as u64;
        if !in_step {
            self.lost.add(Samples::new(frames));
        }
        in_step
    }

    /// Records that `half` has run the block of `frames` frames that starts at `position`.
    pub(crate) fn finish(&self, half: Half, position: u64, frames: usize) {
        self.position(half)
            .store(position + frames as u64, Ordering::Release);
    }

    /// The words of `channel` from stream position `from`, as the span up to the end of the ring
    /// and the span from its start that `frames` frames take.
    fn spans(
        &self,
        channel: usize,
        from: u64,
        frames: usize,
    ) -> (AtomicSamples<'_, F>, AtomicSamples<'_, F>) {
        let start = (from % self.capacity as u64) as usize;
        let first = frames.min(self.capacity - start);
        let base = channel * self.capacity;
        (
            AtomicSamples::new(&self.cells[base + start..base + start + first]),
            AtomicSamples::new(&self.cells[base..base + (frames - first)]),
        )
    }

    /// Writes `source` into `channel` at stream position `delay + position`.
    pub(crate) fn write(&self, channel: usize, position: u64, source: &[F]) {
        let (head, tail) = self.spans(channel, self.delay as u64 + position, source.len());
        let split = head.len().get();
        head.store_from(&source[..split]);
        tail.store_from(&source[split..]);
    }

    /// Reads `destination.len()` frames of `channel` from stream position `position`.
    pub(crate) fn read(&self, channel: usize, position: u64, destination: &mut [F]) {
        let (head, tail) = self.spans(channel, position, destination.len());
        let split = head.len().get();
        head.load_into(&mut destination[..split]);
        tail.load_into(&mut destination[split..]);
    }

    pub(crate) const fn channels(&self) -> usize {
        self.channels
    }
}
