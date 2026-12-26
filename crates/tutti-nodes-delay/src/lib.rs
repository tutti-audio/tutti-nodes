#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-delay needs native 64-bit atomics: it is a graph node, whose controls \
     and readings cross threads. There is no pure form of a node: the signal processing \
     without the graph is in the tutti-dsp crates."
);

mod feedback;
mod phaser;
mod swept;
mod vibrato;

/// The cell a synced node reads its transport from.
pub use arc_lend::Publisher;
pub use feedback::{FeedbackDelay, FeedbackDelayControls, GRID, SyncedFeedbackDelayControls};
pub use phaser::{Phaser, PhaserControls, SyncedPhaserControls};
pub use swept::{SweptDelay, SweptDelayControls, SyncedSweep, SyncedSweptDelayControls};
/// Why `prepare` refuses a synced node's transport.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
/// The playback state a synced node reads.
pub use tutti_timeline;
pub use vibrato::{SyncedVibratoControls, Vibrato, VibratoControls};
