//! The gain nodes: the checks every node passes, the analytic gains, the ramps, the control inputs,
//! idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod crossfade;
mod fade;
mod gain;
mod mix;
mod skip_write;
mod support;
mod vca;
