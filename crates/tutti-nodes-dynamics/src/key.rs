//! The key of a dynamics node.

/// Which signal a node measures to decide how much gain to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The signal itself.
    Own,
    /// A side-chain: a second audio input of the signal's map, which the node declares. The gain
    /// it asks for is applied to the signal; a key with nothing on it reads as silence, which a
    /// compressor leaves alone and a gate closes on.
    SideChain,
}
