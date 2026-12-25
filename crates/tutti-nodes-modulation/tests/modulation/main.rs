//! The modulation sources: the checks every node passes, the figures of the LFO's waves, of the
//! follower's time constants, of the envelope's edges and stages and of the curve an automation plays, the points a
//! recorder takes, the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod automation;
mod envelope;
mod follower;
mod lfo;
mod recorder;
mod sync;
mod transport_rate;
