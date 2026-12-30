//! What the tests of the node crates share beyond `tutti-graph-contract`, which holds the checks
//! every node passes.
//!
//! - [`script()`], [`played`], [`assert_near`], [`amplitude`], [`tone`] and [`through_runner`] are
//!   what the node crates' tests measure with.
//! - [`song`] makes songs for a node that follows a transport, and the functions of a synced node
//!   publish commands to one.
//! - [`midi`] makes the MIDI packets for a node driven by MIDI.
//! - [`write_while_skipped_gives`] holds a write made while a node is skipped to a figure.
//! - [`allocates_nothing`] puts the allocation gate round a call of a test's own.
// The `table` test of this crate lists every node of the repository with the latency each states
// (N111).
#![forbid(unsafe_code)]

mod alloc;
mod measure;
pub mod midi;
pub mod song;
mod synced;
mod waking;

pub use alloc::allocates_nothing;
pub use measure::{
    amplitude, assert_near, assert_same_after, assert_same_bits, bits, channel, frames_to_rest,
    played, played_unwired, played_with_config, render_honouring_idle, rendered_every_block,
    script, standard_script, through_runner, tone,
};
pub use synced::{
    SYNCED_BLOCK, heard_publishing, queued_changes_are_sent_on_their_frames,
    queued_changes_sound_on_their_frames, refuses_the_other_rate, rendered_publishing, song_at,
};
pub use waking::write_while_skipped_gives;

/// The frames of each block of a release check.
pub const RELEASE_BLOCK: usize = 512;
