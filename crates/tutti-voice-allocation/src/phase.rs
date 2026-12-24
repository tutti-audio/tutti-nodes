/// What keeps a voice open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    /// The key is down.
    Key,
    /// A pedal keeps the note after its key came up.
    Pedal,
    /// Released: the envelope is running out.
    Releasing,
}
