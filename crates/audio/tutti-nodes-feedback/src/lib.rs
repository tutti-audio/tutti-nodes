#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod back;
mod ring;
mod send;

use ring::Ring;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_units::Samples;

pub use back::FeedbackReturn;
pub use ring::{DelayShorterThanBlock, PreviousProcessorAlive};
pub use send::FeedbackSend;

/// A feedback pair over `map` with a delay of `delay` frames: a send and the return that plays
/// what the send was given `delay` frames earlier, silence for the first `delay` frames.
///
/// Both halves are prepared with a graph whose largest block is at most `delay` frames; a longer
/// block is refused at `prepare` with [`DelayShorterThanBlock`]. A half may be prepared again once
/// the processor of its last `prepare` is dropped, with a new configuration; until then `prepare`
/// refuses with [`PreviousProcessorAlive`]. The return's `prepare` fills the ring with silence again,
/// so after both halves are prepared again the delay starts over. Allocates the ring, for twice the
/// delay in frames of every channel.
#[must_use]
pub fn feedback<F: Float>(map: ChannelMap, delay: Samples) -> (FeedbackSend<F>, FeedbackReturn<F>) {
    let ring = Arc::new(Ring::new(map.channels().count(), delay.get()));
    (
        FeedbackSend {
            ring: Arc::clone(&ring),
            map,
        },
        FeedbackReturn { ring, map },
    )
}
