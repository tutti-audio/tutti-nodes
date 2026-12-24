//! The answer of a read from a tap.

/// What a read from a tap's ring answers; a read never waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pull<T> {
    /// A value was read.
    Ready(T),
    /// Nothing is in the ring now; the tap's node is still there and more may come.
    Starved,
    /// Nothing is in the ring and the tap's node is gone, so nothing more comes.
    Ended,
}

impl<T> Pull<T> {
    /// The value of a [`Ready`](Self::Ready) answer.
    #[must_use]
    pub fn ready(self) -> Option<T> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Starved | Self::Ended => None,
        }
    }
}
