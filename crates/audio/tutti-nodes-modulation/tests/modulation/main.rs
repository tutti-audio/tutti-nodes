//! The modulation sources: the checks every node passes, the figures of the LFO's waves and of the
//! follower's time constants, the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod follower;
mod lfo;
mod sync;
