#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod automation;
mod follower;
mod lfo;
mod recorder;

/// The cell a synced node reads its transport from.
pub use arc_lend::Publisher;
pub use automation::{Automation, AutomationControls};
pub use follower::{EnvelopeFollower, EnvelopeFollowerControls};
pub use lfo::{Lfo, LfoControls, SyncedLfoControls};
pub use recorder::AutomationRecorder;
pub use tutti_dsp_interpolation::{
    Breakpoint, BreakpointCurve, BreakpointError, Curvature, Exponent, Law,
};
pub use tutti_dsp_oscillator::LfoWave;
/// The playback state a synced node reads.
pub use tutti_timeline;

/// The step of the control grid of the nodes of this crate, in frames: a node takes its controls at
/// every frame that is a multiple of it, counted from frame 0 of the graph's outputs.
pub const GRID: usize = 16;
