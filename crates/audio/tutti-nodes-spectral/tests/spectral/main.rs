//! The pitch shifter: its latency and ring-out against the dsp's, the pitch and the blend it gives
//! a sine, its control inputs, idle and the checks every node passes.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod pitch_shifter;
