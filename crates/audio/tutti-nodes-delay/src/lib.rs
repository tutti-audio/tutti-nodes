#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod feedback;
mod phaser;
mod swept;
mod vibrato;

/// The cell a synced node reads its transport from.
pub use arc_lend::Publisher;
pub use feedback::{FeedbackDelay, FeedbackDelayControls, GRID, SyncedFeedbackDelayControls};
pub use phaser::{Phaser, PhaserControls};
pub use swept::{SweptDelay, SweptDelayControls};
/// The playback state a synced node reads.
pub use tutti_timeline;
pub use vibrato::{Vibrato, VibratoControls};
