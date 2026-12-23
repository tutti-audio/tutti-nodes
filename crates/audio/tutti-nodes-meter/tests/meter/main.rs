//! The meter nodes: the checks every node passes, the figures the standards give, the stamps of
//! the readings, the controls and the request that clears a meter.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod cut;
mod level;
mod loudness;
mod reading;
mod stereo;
mod support;
mod true_peak;
