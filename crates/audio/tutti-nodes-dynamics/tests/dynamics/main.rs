//! The dynamics nodes beside the compressor: the checks every node passes, the static curve or the
//! figure of each, the key, the control inputs and idle.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod brickwall;
mod dynamic_eq;
mod envelope_filter;
mod gate;
mod key_filter;
mod leveller;
mod limiter;
mod multiband;
mod skip_write;
mod support;
mod transient;
mod upward;
