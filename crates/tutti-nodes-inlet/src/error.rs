//! Why an inlet is refused when the graph prepares it.

use core::fmt;
use tutti_units::{SampleRate, Samples};

/// Why an inlet node could not be prepared; it is the cause of the `PrepareError::Failed` the
/// node's `prepare` returns.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum InletError {
    /// The graph's sample rate is not the rate the inlet was made for. An inlet never resamples
    /// between two nominal rates; a producer at another rate is converted before it is written.
    RateMismatch {
        /// The nominal rate the producer writes at, the one the inlet was made for.
        inlet: SampleRate,
        /// The rate of the graph that prepared the inlet.
        graph: SampleRate,
    },
    /// The ring cannot hold the fill the following inlet is to keep and the input one block reads.
    RingTooSmall {
        /// The frames the ring must hold: the target fill, the resampler's delay and the input of
        /// a block of the largest length at the top of the [`ClockRatio`](crate::ClockRatio) band.
        need: Samples,
        /// The frames the ring holds.
        have: Samples,
    },
    /// The node was prepared before: its ring has one reader, which the first processor took.
    AlreadyPrepared,
}

impl fmt::Display for InletError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateMismatch { inlet, graph } => write!(
                f,
                "the inlet is made for {} Hz and the graph runs at {} Hz; an inlet is never resampled between rates",
                inlet.get(),
                graph.get()
            ),
            Self::RingTooSmall { need, have } => write!(
                f,
                "the ring holds {} frames and the following inlet needs {} (the target fill, the resampler's delay and one block's input at the top of the band)",
                have.get(),
                need.get()
            ),
            Self::AlreadyPrepared => f.write_str(
                "the inlet was prepared before: its ring has one reader, which the first processor took",
            ),
        }
    }
}

impl std::error::Error for InletError {}
