//! Why an inlet is refused when the graph prepares it.

use core::fmt;
use tutti_buffers::ChannelCount;
use tutti_units::{SampleRate, Samples};

/// Why an inlet node could not be prepared; it is the cause of the `PrepareError::Failed` the
/// node's `prepare` returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

/// A view of another width than the inlet's: what a push refuses with [`PushError::Width`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WidthMismatch {
    /// The channels of a frame the inlet takes.
    pub inlet: ChannelCount,
    /// The channels of a frame the view has.
    pub view: ChannelCount,
}

impl fmt::Display for WidthMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the inlet takes frames of {} channels and the view has frames of {}",
            self.inlet.count(),
            self.view.count()
        )
    }
}

impl std::error::Error for WidthMismatch {}

/// Why a push to an [`InletWriter`](crate::InletWriter) wrote nothing.
///
/// `Full` and `Disconnected` carry the refused frames back, as
/// [`std::sync::mpsc::TrySendError`] does; `Width` carries both widths, since no frames of that
/// width can be written to this inlet.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PushError<T> {
    /// The ring has not room for all of the frames.
    Full(T),
    /// The node has been dropped.
    Disconnected(T),
    /// The view is not as wide as the inlet's map.
    Width(WidthMismatch),
}

impl<T> fmt::Debug for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => f.write_str("Full(..)"),
            Self::Disconnected(_) => f.write_str("Disconnected(..)"),
            Self::Width(width) => f.debug_tuple("Width").field(width).finish(),
        }
    }
}

impl<T> fmt::Display for PushError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => f.write_str("the ring has not room for the frames"),
            Self::Disconnected(_) => f.write_str("the inlet node was dropped"),
            Self::Width(width) => width.fmt(f),
        }
    }
}

impl<T> std::error::Error for PushError<T> {}
