//! What a read from a tap returns.

/// The result of reading a tap: something, nothing yet, or the end.
///
/// A read never waits.
///
/// # Examples
///
/// ```
/// use tutti_nodes_tap::{EventTap, Pull};
///
/// let (tap, mut reader) = EventTap::<f32>::new(16);
/// // The node is alive and nothing has come yet.
/// assert_eq!(reader.pull(), Pull::Starved);
///
/// // The node is gone, so nothing will come.
/// drop(tap);
/// assert_eq!(reader.pull(), Pull::Ended);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pull<T> {
    /// Something was read.
    Ready(T),
    /// Nothing to read now. The tap is still there, so try again later.
    Starved,
    /// Everything has been read and the tap's node no longer exists.
    Ended,
}

impl<T> Pull<T> {
    /// Returns the value of a [`Ready`](Self::Ready), and `None` otherwise.
    #[must_use]
    pub fn ready(self) -> Option<T> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Starved | Self::Ended => None,
        }
    }
}
