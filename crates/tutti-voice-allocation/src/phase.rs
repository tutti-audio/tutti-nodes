/// Why a voice is still sounding.
///
/// [`VoiceAllocator::phase`](crate::VoiceAllocator::phase) returns it. See there for an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    /// The key is down.
    Key,
    /// The key came up, and a pedal keeps the note sounding.
    Pedal,
    /// The note was let go, and its sound is dying away.
    Releasing,
}
