#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod feedback;
mod phaser;
mod swept;
mod sync;
mod vibrato;

/// The cell a synced node reads its transport from.
pub use arc_lend::Publisher;
pub use feedback::{FeedbackDelay, FeedbackDelayControls, GRID, SyncedFeedbackDelayControls};
pub use phaser::{Phaser, PhaserControls, SyncedPhaserControls};
pub use swept::{SweptDelay, SweptDelayControls, SyncedSweep, SyncedSweptDelayControls};
/// The playback state a synced node reads.
pub use tutti_timeline;
pub use vibrato::{SyncedVibratoControls, Vibrato, VibratoControls};
