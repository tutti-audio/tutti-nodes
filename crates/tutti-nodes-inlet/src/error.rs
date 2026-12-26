//! The errors of the inlets.

use core::fmt;
use tutti_buffers::ChannelCount;
use tutti_units::{SampleRate, Samples};

/// Why an inlet could not be added to a graph.
///
/// It is the cause inside the `PrepareError::Failed` that the graph reports.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::{PrepareError, RenderConfig, testing::NodeRig};
/// use tutti_nodes_inlet::{Inlet, InletError};
/// use tutti_buffers::ChannelMap;
/// use tutti_units::{SampleRate, Samples};
///
/// // Made for 44.1 kHz, put into a graph at 48 kHz (the default).
/// let (mut inlet, _writer) =
///     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(64), SampleRate::HZ_44100);
///
/// let Err(PrepareError::Failed(cause)) = NodeRig::prepare(&mut inlet, RenderConfig::default())
/// else {
///     panic!("the rates differ");
/// };
/// assert!(matches!(
///     cause.downcast_ref::<InletError>(),
///     Some(InletError::RateMismatch { .. })
/// ));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InletError {
    /// The inlet was made for another sample rate than the graph's. An inlet does not convert
    /// between rates, so convert before you write.
    RateMismatch {
        /// The rate the inlet was made for.
        inlet: SampleRate,
        /// The rate of the graph.
        graph: SampleRate,
    },
    /// The queue of a [`FollowingInlet`](crate::FollowingInlet) is too small for its target fill.
    RingTooSmall {
        /// The smallest capacity that works: the target fill and what one block of the largest
        /// length reads at the fastest ratio, with room for the resampler's window.
        need: Samples,
        /// The capacity the queue has.
        have: Samples,
    },
    /// The node is already running: its queue has one reader at a time.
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

/// A push with another number of channels than the inlet's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WidthMismatch {
    /// The number of channels of the inlet.
    pub inlet: ChannelCount,
    /// The number of channels of the samples pushed.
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
/// `Full` and `Disconnected` give the samples back, as [`std::sync::mpsc::TrySendError`] does.
///
/// # Examples
///
/// ```
/// use tutti_buffers::{ChannelMap, Interleaved};
/// use tutti_nodes_inlet::{Inlet, PushError};
/// use tutti_units::{SampleRate, Samples};
///
/// let (inlet, mut writer) =
///     Inlet::<f32>::new(ChannelMap::MONO, Samples::new(2), SampleRate::HZ_48000);
///
/// // Three samples do not fit a queue of two. Nothing is written.
/// let three = Interleaved::mono(&[0.1, 0.2, 0.3]);
/// let Err(PushError::Full(back)) = writer.push(three) else {
///     panic!("it did not fit");
/// };
/// assert_eq!(back.samples(), [0.1, 0.2, 0.3]);
///
/// // Stereo samples into a mono inlet.
/// let stereo = Interleaved::new(&[0.0, 0.0], ChannelMap::STEREO.channels()).unwrap();
/// assert!(matches!(writer.push(stereo), Err(PushError::Width(_))));
///
/// // The node is gone.
/// drop(inlet);
/// let one = Interleaved::mono(&[0.1]);
/// assert!(matches!(writer.push(one), Err(PushError::Disconnected(_))));
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PushError<T> {
    /// The queue has not room for all of it.
    Full(T),
    /// The node no longer exists.
    Disconnected(T),
    /// The samples have another number of channels than the inlet.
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
