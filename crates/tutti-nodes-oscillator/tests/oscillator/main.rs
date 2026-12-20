//! The oscillator node: the checks every node passes, the period and the peak of each wave,
//! frequency modulation, the amplitude control and silence.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod figures;
mod modulation;
mod silence;
mod support;
